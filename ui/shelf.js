const bridge = window.__TAURI__;
const invoke = bridge?.core.invoke;
const ui = Object.fromEntries(
  ["count", "options", "hide", "settings", "auto-show", "empty", "items", "status", "export", "remove", "clear"]
    .map((id) => [id, document.getElementById(id)]),
);
const shelf = document.querySelector(".shelf");
let entries = [];
let selection = new Set();
let anchor = null;
let pointer = null;
let exporting = false;

function feedback(message, error = false) {
  ui.status.textContent = message;
  ui.status.classList.toggle("error", error);
}

function updateSelection() {
  for (const row of ui.items.children) {
    row.setAttribute("aria-selected", selection.has(row.dataset.id));
  }
  ui.remove.disabled = selection.size === 0;
}

function render(snapshot) {
  entries = snapshot.items;
  selection = new Set(entries.filter((entry) => selection.has(entry.id)).map((entry) => entry.id));
  const rows = entries.map((item) => {
    const row = document.createElement("div");
    row.className = "item";
    row.dataset.id = item.id;
    row.setAttribute("role", "option");
    row.tabIndex = 0;
    row.title = item.location;
    const icon = document.createElement("span");
    icon.className = `kind ${item.kind}`;
    icon.setAttribute("aria-hidden", "true");
    const text = document.createElement("div");
    const name = document.createElement("span");
    name.className = "item-name";
    name.textContent = item.name;
    const detail = document.createElement("span");
    detail.className = "item-detail";
    detail.textContent = item.detail;
    text.append(name, detail);
    row.append(icon, text);
    return row;
  });
  ui.items.replaceChildren(...rows);
  ui.empty.hidden = entries.length > 0;
  ui.items.hidden = entries.length === 0;
  ui.count.textContent = entries.length === 1 ? "1 item" : `${entries.length} itens`;
  ui.export.disabled = entries.length === 0;
  ui.clear.disabled = entries.length === 0;
  ui["auto-show"].checked = snapshot.autoShow;
  if (!snapshot.hotkey) {
    const shortcut = document.querySelector(".shortcut");
    shortcut.textContent = "Abra pelo ícone na bandeja do Windows.";
  }
  updateSelection();
}

function select(id, { toggle = false, range = false } = {}) {
  const start = entries.findIndex((item) => item.id === anchor);
  const end = entries.findIndex((item) => item.id === id);
  if (range && start !== -1 && end !== -1) {
    const ids = entries.slice(Math.min(start, end), Math.max(start, end) + 1).map((item) => item.id);
    selection = new Set(toggle ? [...selection, ...ids] : ids);
  } else if (toggle) {
    if (selection.has(id)) selection.delete(id);
    else selection.add(id);
    anchor = id;
  } else {
    selection = new Set([id]);
    anchor = id;
  }
  updateSelection();
}

function setSettings(open) {
  ui.settings.hidden = !open;
  ui.options.setAttribute("aria-expanded", open);
}

async function command(name, args) {
  try {
    return await invoke?.(name, args);
  } catch (error) {
    feedback(String(error), true);
  }
}

function stageDrag(event, all, collapse = null) {
  if (!event.isPrimary || event.button !== 0 || exporting) return;
  pointer = { id: event.pointerId, x: event.clientX, y: event.clientY, all, collapse };
}

ui.items.addEventListener("pointerdown", (event) => {
  if (!event.isPrimary || event.button !== 0) return;
  const row = event.target.closest(".item");
  if (!row) return;
  const id = row.dataset.id;
  const toggle = event.ctrlKey;
  const range = event.shiftKey;
  const preserve = selection.has(id) && !toggle && !range;
  if (!preserve) select(id, { toggle, range });
  if (selection.has(id)) stageDrag(event, false, preserve ? id : null);
});

ui.export.addEventListener("pointerdown", (event) => stageDrag(event, true));
ui.export.addEventListener("click", () => {
  if (!exporting) feedback("Segure o botão e arraste o lote até o destino.");
});

window.addEventListener("pointermove", (event) => {
  if (!pointer || event.pointerId !== pointer.id || !(event.buttons & 1)) return;
  if (Math.hypot(event.clientX - pointer.x, event.clientY - pointer.y) < 5) return;
  const ids = pointer.all ? null : [...selection];
  pointer = null;
  exporting = true;
  command("begin_drag", { ids }).finally(() => { exporting = false; });
});

window.addEventListener("pointerup", (event) => {
  if (pointer?.id !== event.pointerId) return;
  if (pointer.collapse) select(pointer.collapse);
  pointer = null;
});
window.addEventListener("pointercancel", () => { pointer = null; });
window.addEventListener("dragstart", (event) => event.preventDefault());
window.addEventListener("blur", () => { pointer = null; });
ui.items.addEventListener("click", (event) => {
  if (event.detail !== 0) return;
  const row = event.target.closest(".item");
  if (row) select(row.dataset.id, { toggle: event.ctrlKey, range: event.shiftKey });
});

ui.options.addEventListener("click", () => setSettings(ui.settings.hidden));
ui.hide.addEventListener("click", () => command("hide_shelf"));
ui.remove.addEventListener("click", () => command("remove_items", { ids: [...selection] }));
ui.clear.addEventListener("click", () => command("clear_shelf"));
ui["auto-show"].addEventListener("change", async (event) => {
  const wanted = event.target.checked;
  const saved = await command("set_auto_show", { enabled: wanted });
  if (saved === undefined) event.target.checked = !wanted;
});

document.addEventListener("pointerdown", (event) => {
  if (!ui.settings.hidden && !ui.settings.contains(event.target) && !ui.options.contains(event.target)) {
    setSettings(false);
  }
});
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") {
    if (!ui.settings.hidden) setSettings(false);
    else command("hide_shelf");
  } else if (event.key === "Delete" && selection.size) {
    command("remove_items", { ids: [...selection] });
  } else if (event.key.toLowerCase() === "a" && event.ctrlKey && ui.items.contains(document.activeElement)) {
    event.preventDefault();
    selection = new Set(entries.map((item) => item.id));
    updateSelection();
  } else if (event.key === " " && event.target.matches(".item")) {
    event.preventDefault();
    select(event.target.dataset.id, { toggle: event.ctrlKey, range: event.shiftKey });
  }
});

if (bridge) {
  await bridge.event.listen("shelf-change", ({ payload }) => render(payload));
  await bridge.event.listen("shelf-hover", ({ payload }) => shelf.classList.toggle("over", payload === true));
  await bridge.event.listen("shelf-feedback", ({ payload }) => feedback(payload.message, payload.error));
  const initial = await command("get_shelf");
  if (initial) render(initial);
}
