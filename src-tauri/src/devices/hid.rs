use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::null,
    time::Duration,
};
use windows_sys::Win32::{
    Devices::{
        DeviceAndDriverInstallation::{
            CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_SizeW,
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CR_BUFFER_SMALL, CR_SUCCESS,
        },
        HumanInterfaceDevice::{
            HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid, HidD_GetPreparsedData,
            HidP_GetCaps, HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS,
        },
    },
    Foundation::{ERROR_IO_PENDING, HANDLE, WAIT_FAILED, WAIT_OBJECT_0},
    Storage::FileSystem::{
        ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE,
    },
    System::{
        Threading::{CreateEventW, WaitForSingleObject},
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    },
};

pub const REPORT_LEN: usize = 20;
pub const LONG_REPORT: u8 = 0x11;
const SHORT_REPORT: u8 = 0x10;

pub fn receiver_interfaces() -> io::Result<Vec<String>> {
    let mut guid = windows_sys::core::GUID::default();
    // The HID class GUID addresses top-level collections, including vendor collections.
    unsafe { HidD_GetHidGuid(&mut guid) };
    loop {
        let mut size = 0;
        let result = unsafe {
            CM_Get_Device_Interface_List_SizeW(
                &mut size,
                &guid,
                null(),
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        if result != CR_SUCCESS {
            return Err(io::Error::other(format!(
                "CM_Get_Device_Interface_List_SizeW: {result:#x}"
            )));
        }
        let mut paths = vec![0; size as usize];
        let result = unsafe {
            CM_Get_Device_Interface_ListW(
                &guid,
                null(),
                paths.as_mut_ptr(),
                size,
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        if result == CR_BUFFER_SMALL {
            continue;
        }
        if result != CR_SUCCESS {
            return Err(io::Error::other(format!(
                "CM_Get_Device_Interface_ListW: {result:#x}"
            )));
        }
        return Ok(paths
            .split(|code| *code == 0)
            .take_while(|path| !path.is_empty())
            .map(String::from_utf16_lossy)
            .filter(|path| path.to_ascii_lowercase().contains("vid_046d&pid_c53f"))
            .collect());
    }
}

fn vendor_collection(file: &File) -> Option<HIDP_CAPS> {
    let handle = file.as_raw_handle();
    let mut attributes = HIDD_ATTRIBUTES {
        Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    let mut data = 0isize;
    unsafe {
        if !HidD_GetAttributes(handle, &mut attributes)
            || (attributes.VendorID, attributes.ProductID) != (0x046d, 0xc53f)
            || !HidD_GetPreparsedData(handle, &mut data)
        {
            return None;
        }
        let mut caps = HIDP_CAPS::default();
        let result = HidP_GetCaps(data, &mut caps);
        HidD_FreePreparsedData(data);
        (result == HIDP_STATUS_SUCCESS
            && (caps.UsagePage, caps.Usage) == (0xff00, 0x02)
            && caps.InputReportByteLength as usize >= REPORT_LEN
            && caps.OutputReportByteLength as usize >= REPORT_LEN)
            .then_some(caps)
    }
}

pub struct Channel {
    file: File,
    event: OwnedHandle,
    input: Vec<u8>,
    output: Vec<u8>,
}

impl Channel {
    pub fn open(path: &str) -> io::Result<Option<Self>> {
        let mut options = OpenOptions::new();
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        let descriptor = options.clone().access_mode(0).open(path)?;
        let Some(caps) = vendor_collection(&descriptor) else {
            return Ok(None);
        };
        let file = options
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(path)?;
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(Self {
            file,
            event: unsafe { OwnedHandle::from_raw_handle(event) },
            input: vec![0; caps.InputReportByteLength.into()],
            output: vec![0; caps.OutputReportByteLength.into()],
        }))
    }

    pub fn write(&mut self, report: &[u8; REPORT_LEN], timeout: Duration) -> io::Result<bool> {
        self.output[..REPORT_LEN].copy_from_slice(report);
        let length = self.output.len();
        let result = transfer(
            &self.file,
            &self.event,
            timeout,
            |handle, count, overlapped| unsafe {
                WriteFile(
                    handle,
                    self.output.as_ptr(),
                    length as u32,
                    count,
                    overlapped,
                )
            },
        )?;
        Ok(result == Some(length as u32))
    }

    pub fn read(&mut self, timeout: Duration) -> io::Result<Option<[u8; REPORT_LEN]>> {
        self.input.fill(0);
        let result = transfer(
            &self.file,
            &self.event,
            timeout,
            |handle, count, overlapped| unsafe {
                ReadFile(
                    handle,
                    self.input.as_mut_ptr(),
                    self.input.len() as u32,
                    count,
                    overlapped,
                )
            },
        )?;
        Ok(result.map(|count| {
            let mut report = [0; REPORT_LEN];
            let length = (count as usize).min(REPORT_LEN);
            if (self.input[0] == LONG_REPORT && length == REPORT_LEN)
                || (self.input[0] == SHORT_REPORT && length >= 7)
            {
                report[..length].copy_from_slice(&self.input[..length]);
            }
            report
        }))
    }
}

fn transfer(
    file: &File,
    event: &OwnedHandle,
    timeout: Duration,
    start: impl FnOnce(HANDLE, *mut u32, *mut OVERLAPPED) -> i32,
) -> io::Result<Option<u32>> {
    let handle = file.as_raw_handle();
    let mut overlapped = OVERLAPPED {
        hEvent: event.as_raw_handle(),
        ..Default::default()
    };
    let mut count = 0;
    if start(handle, &mut count, &mut overlapped) != 0 {
        return Ok(Some(count));
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
        return Err(error);
    }

    let wait = unsafe {
        WaitForSingleObject(
            event.as_raw_handle(),
            timeout.as_millis().min(u32::MAX as u128 - 1) as u32,
        )
    };
    if wait == WAIT_OBJECT_0 {
        return if unsafe { GetOverlappedResult(handle, &overlapped, &mut count, 0) } != 0 {
            Ok(Some(count))
        } else {
            Err(io::Error::last_os_error())
        };
    }

    let wait_error = (wait == WAIT_FAILED).then(io::Error::last_os_error);
    // The stack OVERLAPPED and report buffer must stay alive until cancellation completes.
    unsafe { CancelIoEx(handle, &overlapped) };
    let completed = unsafe { GetOverlappedResult(handle, &overlapped, &mut count, 1) } != 0;
    match wait_error {
        Some(error) => Err(error),
        None => Ok(completed.then_some(count)),
    }
}
