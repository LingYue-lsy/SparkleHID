import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./style.css";

type Theme = "auto" | "light" | "dark";
type PopupKind = "card" | "menu";
type DpiRange = { min: number; max: number; step: number };
type Device = {
  id: string;
  name: string;
  kind: "mouse" | "keyboard" | "headset";
  canCharge: boolean;
  battery: { percent: number; charging: boolean };
  dpiRange: DpiRange | null;
  dpi: number | null;
  presets: [number, number, number, number];
};
type Snapshot = {
  devices: Device[];
  theme: Theme;
  appDark: boolean;
  autoStart: boolean;
  revision: number;
};
type Presentation = { token: number; kind: PopupKind | null; refresh: boolean };
type PopupLayout = {
  edge: "top" | "bottom" | "left" | "right";
  left: number;
  top: number;
  right: number;
  bottom: number;
  maxHeight: number;
};

const SLIDER_MAX = 4000;
const SLIDER_STEP = 50;
const LOW_BATTERY = 10;
const byId = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const card = byId("macPopover");
const menu = byId("trayContextMenu");
const viewport = byId("viewsViewport");
const track = byId("viewsTrack");
const list = byId("viewList");
const dpiView = byId("viewDpi");
const listContainer = byId("deviceListContainer");
const manual = byId<HTMLInputElement>("dpiManualInput");
const slider = byId("macSlider");
const grid = byId("dpiPresetsGrid");
const autoStart = byId<HTMLButtonElement>("ctxAutoStart");
const themeOptions = [...menu.querySelectorAll<HTMLButtonElement>(".theme-opt")];
const startedCheck = menu.querySelector<SVGElement>("#ctxAutoStartCheck")!;

let snapshot: Snapshot = { devices: [], theme: "auto", appDark: false, autoStart: false, revision: -1 };
let presentation: Presentation = { token: -1, kind: null, refresh: false };
let selectedId: string | null = null;
let fitted: { token: number; width: number; height: number; maxHeight: number } | undefined;
let cardLayoutToken: number | undefined;
let editing: { device: Device; slot: number; input: HTMLInputElement } | null = null;
let drag: { id: string; pointerId: number; dpi: number } | null = null;
const pendingDpi = new Map<string, { value: number }>();
let dpiWrites = Promise.resolve();

const clamp = (value: number, min: number, max: number) => Math.max(min, Math.min(max, value));
const selected = () => snapshot.devices.find(device => device.id === selectedId);
const displayedDpi = (device: Device) => drag?.id === device.id
  ? drag.dpi
  : pendingDpi.get(device.id)?.value ?? device.dpi!;

function sanitize(input: HTMLInputElement) {
  input.value = input.value.replace(/[^0-9]/g, "").slice(0, 5);
}

function numericDpi(input: HTMLInputElement, range: DpiRange): number | null {
  if (input.value === "") return null;
  const value = clamp(Number(input.value), range.min, range.max);
  return range.min + Math.round((value - range.min) / range.step) * range.step;
}

const deviceIcons: Record<Device["kind"], string> = {
  mouse: '<rect x="6" y="3" width="12" height="18" rx="6"></rect><line x1="12" y1="7" x2="12" y2="10.5"></line>',
  keyboard: '<rect x="2" y="6" width="20" height="12" rx="2.5"></rect><path d="M6 10h.01M10 10h.01M14 10h.01M18 10h.01M8 14h8"></path>',
  headset: '<path d="M3 18v-6a9 9 0 0 1 18 0v6"></path><path d="M21 19a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3zM3 19a2 2 0 0 0 2 2h1a2 2 0 0 0 2-2v-3a2 2 0 0 0-2-2H3z"></path>',
};

const rows = new Map<string, HTMLElement>();

function makeRow(device: Device): HTMLElement {
  const row = document.createElement("div");
  row.className = "device-row flex items-center gap-3 px-2.5 py-2.5";
  row.dataset.deviceId = device.id;
  row.innerHTML = [
    '<div data-icon class="device-icon-bg w-9 h-9 rounded-xl flex items-center justify-center shrink-0">',
    '<svg class="w-5 h-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">',
    deviceIcons[device.kind], '</svg></div>',
    '<div class="flex-1 min-w-0">',
    '<div class="flex items-center justify-between gap-2 mb-1.5">',
    '<span data-name class="text-[13px] font-semibold truncate"></span>',
    '<div data-percent class="flex items-center gap-1 shrink-0 tabular-nums text-[12px]">',
    '<span data-charge class="charging-mark text-emerald-500 text-[12px]" title="充电中" hidden>⚡\uFE0E</span><span data-percent-value></span>',
    '</div></div>',
    '<div class="bat-track h-1.5 w-full rounded-full overflow-hidden">',
    '<div data-fill class="h-full rounded-full transition-all duration-300"></div>',
    '</div></div>',
    '<svg data-chevron class="w-3.5 h-3.5 opacity-35 shrink-0" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polyline points="9 18 15 12 9 6"></polyline></svg>',
  ].join("");
  row.addEventListener("click", () => openDpi(device.id));
  row.addEventListener("keydown", event => {
    if (row.tabIndex !== 0 || !["Enter", " "].includes(event.key)) return;
    event.preventDefault();
    openDpi(device.id);
  });
  return row;
}

function renderList() {
  const onlineIds = new Set(snapshot.devices.map(device => device.id));
  for (const [id, row] of rows) {
    if (!onlineIds.has(id)) {
      row.remove();
      rows.delete(id);
    }
  }
  for (const device of snapshot.devices) {
    let row = rows.get(device.id);
    if (!row) {
      row = makeRow(device);
      rows.set(device.id, row);
      listContainer.append(row);
    }
    const low = device.battery.percent <= LOW_BATTERY;
    const charging = device.canCharge && device.battery.charging;
    const dpiAvailable = device.dpi !== null && device.dpiRange !== null;
    row.classList.toggle("clickable", dpiAvailable);
    row.classList.toggle("cursor-pointer", dpiAvailable);
    row.classList.toggle("cursor-default", !dpiAvailable);
    if (dpiAvailable) {
      row.setAttribute("role", "button");
      row.tabIndex = 0;
    } else {
      row.removeAttribute("role");
      row.removeAttribute("tabindex");
    }
    row.querySelector("[data-chevron]")!.classList.toggle("hidden", !dpiAvailable);
    const icon = row.querySelector("[data-icon]")!;
    icon.classList.toggle("text-red-500", low);
    icon.classList.toggle("opacity-85", !low);
    row.querySelector("[data-name]")!.textContent = device.name;
    row.querySelector("[data-percent-value]")!.textContent = device.battery.percent + "%";
    const percent = row.querySelector("[data-percent]")!;
    percent.classList.toggle("text-red-500", low);
    percent.classList.toggle("font-semibold", low);
    percent.classList.toggle("opacity-80", !low);
    row.querySelector<HTMLElement>("[data-charge]")!.hidden = !charging;
    const fill = row.querySelector<HTMLElement>("[data-fill]")!;
    fill.className = "h-full rounded-full transition-all duration-300 " + (low
      ? "bg-red-500"
      : charging ? "bg-emerald-500" : "bg-[#007aff]");
    fill.style.width = device.battery.percent + "%";
  }
  byId("noDevices").hidden = rows.size !== 0;
  listContainer.hidden = rows.size === 0;
}

function syncView() {
  const showDpi = selectedId !== null;
  list.inert = showDpi;
  dpiView.inert = !showDpi;
  track.classList.toggle("show-dpi", showDpi);
  if (!card.hidden) viewport.style.height = `${(showDpi ? dpiView : list).offsetHeight}px`;
}

function openDpi(id: string) {
  const device = snapshot.devices.find(item => item.id === id);
  if (device?.dpi == null || !device.dpiRange) return;
  selectedId = id;
  renderDpi();
  if (cardLayoutToken !== presentation.token) syncView();
}

function resetDpi() {
  finishPreset(false);
  drag = null;
  selectedId = null;
}

function backToList() {
  resetDpi();
  if (cardLayoutToken !== presentation.token) syncView();
}

const presetButtons = [0, 1, 2, 3].map(slot => {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "preset-pill tabular-nums py-1.5 rounded-xl text-[12px] font-semibold text-center";
  button.title = "单击切换，双击修改预设值";
  button.addEventListener("click", event => {
    const device = selected();
    if (!device || event.detail > 1) return;
    applyDpi(device, device.presets[slot]);
  });
  button.addEventListener("dblclick", () => editPreset(slot));
  grid.append(button);
  return button;
});

function renderDpi(forceInput = false) {
  const device = selected();
  if (!device?.dpiRange || device.dpi === null) return;
  const dpi = displayedDpi(device);
  const min = device.dpiRange.min;
  const name = byId("dpiDeviceName");
  name.textContent = device.name;
  name.title = device.name;
  byId("sliderMinLabel").textContent = String(min);
  if (forceInput || document.activeElement !== manual) manual.value = String(dpi);

  const effective = clamp(dpi, min, SLIDER_MAX);
  const percent = 10 + (effective - min) / (SLIDER_MAX - min) * 90 + "%";
  byId("macSliderFill").style.width = percent;
  byId("macSliderThumb").style.left = percent;
  slider.setAttribute("aria-valuemin", String(min));
  slider.setAttribute("aria-valuemax", String(SLIDER_MAX));
  slider.setAttribute("aria-valuenow", String(effective));
  byId("sliderOverHint").classList.toggle("hidden", dpi <= SLIDER_MAX);

  const match = device.presets.indexOf(dpi);
  presetButtons.forEach((button, slot) => {
    button.textContent = String(device.presets[slot]);
    button.classList.toggle("active", match === slot);
    button.setAttribute("aria-pressed", String(match === slot));
  });
}

function applyDpi(device: Device, dpi: number, presetSaved?: Promise<boolean>) {
  if (dpi === displayedDpi(device)) {
    renderDpi(true);
    return;
  }
  const pending = { value: dpi };
  pendingDpi.set(device.id, pending);
  renderDpi(true);
  dpiWrites = dpiWrites.then(async () => {
    try {
      if (presetSaved && !await presetSaved) return;
      acceptSnapshot(await invoke<Snapshot>("set_dpi", { id: device.id, dpi }));
    } catch (error) {
      console.error(error);
    } finally {
      if (pendingDpi.get(device.id) === pending) {
        pendingDpi.delete(device.id);
        renderDpi();
      }
    }
  });
}

function editPreset(slot: number) {
  const device = selected();
  if (!device?.dpiRange || editing) return;
  const input = document.createElement("input");
  input.type = "text";
  input.inputMode = "numeric";
  input.autocomplete = "off";
  input.spellcheck = false;
  input.maxLength = 5;
  input.value = String(device.presets[slot]);
  input.className = "preset-edit-input dpi-input-box tabular-nums w-full text-center text-[12px] font-semibold py-1.5 rounded-xl";
  input.setAttribute("aria-label", "修改档位 " + (slot + 1));
  input.addEventListener("blur", () => finishPreset(true));
  input.addEventListener("input", () => sanitize(input));
  input.addEventListener("keydown", event => {
    if (event.key === "Enter") input.blur();
    if (event.key === "Escape") {
      event.preventDefault();
      finishPreset(false);
      presetButtons[slot].focus();
    }
  });
  editing = { device, slot, input };
  presetButtons[slot].replaceWith(input);
  input.focus();
  input.select();
}

function finishPreset(commit: boolean) {
  if (!editing) return;
  const { device, slot, input } = editing;
  editing = null;
  input.replaceWith(presetButtons[slot]);
  const dpi = commit ? numericDpi(input, device.dpiRange!) : null;
  if (dpi !== null) savePreset(device, slot, dpi, true);
}

function savePreset(device: Device, slot: number, dpi: number, activate: boolean) {
  const saved = invoke<Snapshot>("save_preset", { id: device.id, index: slot, dpi }).then(next => {
    acceptSnapshot(next);
    return true;
  }, error => {
    console.error(error);
    return false;
  });
  if (activate) applyDpi(device, dpi, saved);
}

manual.addEventListener("focus", () => manual.select());
manual.addEventListener("input", () => sanitize(manual));
manual.addEventListener("blur", () => {
  const device = selected();
  if (!device?.dpiRange) return;
  const dpi = numericDpi(manual, device.dpiRange);
  if (dpi !== null) applyDpi(device, dpi);
  else renderDpi(true);
});
manual.addEventListener("keydown", event => {
  if (event.key === "Enter") manual.blur();
  if (event.key === "Escape") {
    event.preventDefault();
    renderDpi(true);
    manual.blur();
  }
});

function previewDrag(event: PointerEvent) {
  if (drag?.pointerId !== event.pointerId) return;
  const device = selected();
  if (!device?.dpiRange) return;
  const bounds = slider.getBoundingClientRect();
  const ratio = clamp((event.clientX - bounds.left) / bounds.width, 0, 1);
  const min = device.dpiRange.min;
  drag.dpi = clamp(min + Math.round(ratio * (SLIDER_MAX - min) / SLIDER_STEP) * SLIDER_STEP, min, SLIDER_MAX);
  renderDpi(true);
}

slider.addEventListener("pointerdown", event => {
  const device = selected();
  if (!device?.dpiRange || event.button !== 0 || drag) return;
  slider.focus({ preventScroll: true });
  drag = { id: device.id, pointerId: event.pointerId, dpi: displayedDpi(device) };
  slider.setPointerCapture(event.pointerId);
  previewDrag(event);
});
slider.addEventListener("pointermove", previewDrag);
slider.addEventListener("pointerup", event => {
  if (drag?.pointerId !== event.pointerId) return;
  previewDrag(event);
  const value = drag.dpi;
  drag = null;
  const device = selected();
  if (device) applyDpi(device, value);
});
slider.addEventListener("lostpointercapture", () => {
  if (drag) {
    drag = null;
    renderDpi(true);
  }
});
slider.addEventListener("keydown", event => {
  const device = selected();
  if (!device?.dpiRange) return;
  const min = device.dpiRange.min;
  const effective = clamp(displayedDpi(device), min, SLIDER_MAX);
  const keys: Record<string, number> = {
    ArrowLeft: effective - SLIDER_STEP,
    ArrowDown: effective - SLIDER_STEP,
    ArrowRight: effective + SLIDER_STEP,
    ArrowUp: effective + SLIDER_STEP,
    Home: min,
    End: SLIDER_MAX,
  };
  const value = keys[event.key];
  if (value === undefined) return;
  event.preventDefault();
  applyDpi(device, clamp(value, min, SLIDER_MAX));
});

function acceptSnapshot(next: Snapshot) {
  if (next.revision <= snapshot.revision) return;
  const deviceCountChanged = next.devices.length !== snapshot.devices.length;
  snapshot = next;
  card.classList.toggle("theme-dark", next.appDark);
  card.classList.toggle("theme-light", !next.appDark);
  menu.classList.toggle("sys-dark", next.appDark);
  menu.classList.toggle("sys-light", !next.appDark);
  for (const button of themeOptions) {
    const active = button.dataset.mode === next.theme;
    button.className = "theme-opt px-2 py-1 rounded-md text-[11.5px] transition text-center " + (active
      ? "font-semibold bg-[#007aff] text-white shadow-sm"
      : "font-medium opacity-70 hover:opacity-100");
    button.setAttribute("aria-pressed", String(active));
  }
  autoStart.setAttribute("aria-pressed", String(next.autoStart));
  startedCheck.style.opacity = next.autoStart ? "1" : "0";
  renderList();
  const device = selected();
  const resetView = selectedId !== null && (device?.dpi == null || !device.dpiRange);
  if (resetView) resetDpi();
  else renderDpi();

  if (card.classList.contains("open") && (deviceCountChanged || resetView)) {
    void updateCardLayout(presentation);
  }
}

function geometryTransitions(element: HTMLElement) {
  return element.getAnimations().filter(animation => animation instanceof CSSTransition
    && ["opacity", "transform", "height"].includes(animation.transitionProperty));
}

async function fitToContent(next: Presentation, waitForMotion: boolean) {
  if (!next.kind) return false;
  const showCard = next.kind === "card";
  const surface = showCard ? card : menu;
  const borders = getComputedStyle(card);
  const borderHeight = Math.ceil(parseFloat(borders.borderTopWidth) + parseFloat(borders.borderBottomWidth));
  const { token } = next;

  while (presentation === next) {
    const width = surface.offsetWidth;
    // Read the panes' natural heights, which stay independent of the animated viewport.
    const naturalHeight = showCard ? Math.max(list.scrollHeight, dpiView.scrollHeight) + borderHeight : menu.offsetHeight;
    const maxHeight = fitted?.token === token ? fitted.maxHeight : Infinity;
    const height = Math.min(naturalHeight, maxHeight);
    if (fitted?.token === token && fitted.width === width && fitted.height === height) {
      if (showCard) syncView();
      return true;
    }

    if (waitForMotion) {
      const moving = [card, viewport, track].flatMap(geometryTransitions);
      if (moving.length) {
        await Promise.allSettled(moving.map(animation => animation.finished));
        continue;
      }
    }

    const layout = await invoke<PopupLayout | null>("resize_popup", { token, width, height });
    if (!layout || presentation !== next) return false;
    fitted = { token, width, height: Math.min(height, layout.maxHeight), maxHeight: layout.maxHeight };
    document.body.dataset.popupEdge = layout.edge;
    for (const side of ["left", "top", "right", "bottom"] as const) {
      document.body.style.setProperty(`--popup-${side}`, `${layout[side]}px`);
    }
    if (showCard) {
      document.body.style.setProperty("--popup-pane-max-height", `${Math.max(1, layout.maxHeight - borderHeight)}px`);
    }
  }
  return false;
}

async function updateCardLayout(next: Presentation) {
  if (cardLayoutToken === next.token) return;
  cardLayoutToken = next.token;
  try {
    await fitToContent(next, true);
  } catch (error) {
    console.error(error);
    if (presentation === next) syncView();
  } finally {
    if (cardLayoutToken === next.token) cardLayoutToken = undefined;
  }
}

async function present(next: Presentation) {
  if (next.token <= presentation.token) return;
  const previous = presentation.kind;
  presentation = next;
  if (document.activeElement instanceof HTMLInputElement) document.activeElement.blur();
  card.classList.remove("open");
  card.classList.add("closed");
  menu.classList.add("hidden-menu");
  card.inert = true;
  menu.inert = true;

  if (!next.kind) {
    const closing = geometryTransitions(previous === "menu" ? menu : card);
    if (closing.length) {
      await Promise.race([
        Promise.allSettled(closing.map(animation => animation.finished)),
        new Promise(resolve => window.setTimeout(resolve, 320)),
      ]);
    }
    if (presentation !== next) return;
    card.hidden = true;
    menu.hidden = true;
    resetDpi();
    await invoke("hide_popup", { token: next.token });
    return;
  }

  const showCard = next.kind === "card";
  const surface = showCard ? card : menu;
  card.hidden = !showCard;
  menu.hidden = showCard;
  card.classList.add("preparing");
  viewport.classList.remove("refreshing");
  document.body.style.removeProperty("--popup-pane-max-height");
  resetDpi();

  if (!await fitToContent(next, false) || presentation !== next) return;
  void surface.offsetHeight;
  if (!await invoke<boolean>("show_popup", { token: next.token }) || presentation !== next) return;
  // Give WebView2 a paint at the new window bounds with the surface still closed.
  await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
  if (!await fitToContent(next, false) || presentation !== next) return;

  surface.inert = false;
  card.classList.remove("preparing");
  if (showCard) {
    card.classList.replace("closed", "open");
    if (next.refresh) viewport.classList.add("refreshing");
  } else {
    menu.classList.remove("hidden-menu");
  }
}

byId("btnBackToList").addEventListener("click", backToList);
for (const button of themeOptions) {
  button.addEventListener("click", () => {
    void invoke<Snapshot>("set_theme", { theme: button.dataset.mode }).then(acceptSnapshot).catch(console.error);
  });
}
autoStart.addEventListener("click", () => {
  void invoke<Snapshot>("set_auto_start", { enabled: !snapshot.autoStart }).then(acceptSnapshot).catch(console.error);
});
byId("ctxRefresh").addEventListener("click", () => { void invoke("refresh_from_menu").catch(console.error); });
byId("ctxExit").addEventListener("click", () => { void invoke("quit").catch(console.error); });

document.addEventListener("contextmenu", event => event.preventDefault());
document.addEventListener("pointerdown", event => {
  const surface = presentation.kind === "card" ? card : menu;
  if (presentation.kind && !surface.contains(event.target as Node)) {
    void invoke("dismiss_popup", { token: presentation.token }).catch(console.error);
  }
});
window.addEventListener("keydown", event => {
  if (event.key === "Escape" && presentation.kind) {
    void invoke("dismiss_popup", { token: presentation.token }).catch(console.error);
  }
});

async function bootstrap() {
  await Promise.all([
    listen<Snapshot>("snapshot", event => acceptSnapshot(event.payload)),
    listen<Presentation>("present", event => { void present(event.payload).catch(console.error); }),
  ]);
  const initial = await invoke<{ snapshot: Snapshot; presentation: Presentation }>("bootstrap");
  acceptSnapshot(initial.snapshot);
  await present(initial.presentation);
}

void bootstrap().catch(console.error);

