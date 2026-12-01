"use strict";

const initial = JSON.parse(document.getElementById("inventory").textContent);

const comparisonPanel = document.getElementById("comparison");
const changeList = document.getElementById("changes");
const changeRows = new Map();
const treeView = document.getElementById("tree-view");
let currentPayload = JSON.stringify(initial);
let comparison = null;
let activeChange = null;
const canvases = {};
const overlay = document.getElementById("cross-pane-links");
let pendingFrame = 0;
let activeTargets = {};
let showingChangePaths = false;
let activeView = "tree";
let navigation;
const graphs = createGraphView(cameraChanged);
const viewButtons = [...document.querySelectorAll("[data-view]")];

function activateView(view) {
  activeView = view;
  const showGraph = view !== "tree";
  for (const tab of viewButtons) tab.setAttribute("aria-pressed", String(tab.dataset.view === view));
  document.body.classList.toggle("graph-mode", showGraph);
  document.getElementById("workspace").hidden = showGraph;
  graphs.element.hidden = !showGraph;
  treeView.hidden = showGraph || !activeChange;
  if (showGraph) graphs.show(view, comparison || initial);
  else refreshConnections();
}

for (const button of viewButtons) {
  button.onclick = () => activateView(button.dataset.view);
}

function cameraChanged(viewport) {
  if (!viewport.closest("[hidden]") && !viewport.classList.contains("dragging")) navigation?.schedule();
  if (comparison && activeView === "tree") refreshConnections();
}

function captureNavigation() {
  if (activeView !== "tree") return { view: activeView, graph: graphs.snapshot() };
  return {
    view: "tree",
    change: comparison?.changes.indexOf(activeChange) ?? -1,
    targets: activeTargets,
    focused: showingChangePaths,
    panes: Object.fromEntries(Object.entries(canvases).map(([side, canvas]) => [side, canvas.snapshot()]))
  };
}

function restoreNavigation(state) {
  activateView(state.view);
  if (state.graph) {
    graphs.restore(state.graph);
    return;
  }
  if (comparison) {
    const side = Object.keys(state.targets)[0];
    jumpToChange(comparison.changes[state.change], side, state.targets[side]);
    if (showingChangePaths !== state.focused) showChangePaths(state.focused);
  }
  for (const [side, pane] of Object.entries(state.panes)) canvases[side].restore(pane);
}
function drawConnections() {
  pendingFrame = 0;
  const kind = activeChange && changeKind(activeChange);
  if (!["Moved", "Split"].includes(kind)) {
    overlay.replaceChildren();
    return;
  }
  const start = canvases.before.visibleNode(changePaths(activeChange, "before")[0]);
  const bounds = panes.getBoundingClientRect();
  const wires = [];
  for (const path of changePaths(activeChange, "after")) {
    const end = canvases.after.visibleNode(path);
    if (!start || !end) continue;
    const x1 = start.right - bounds.left + 2;
    const y1 = (start.top + start.bottom) / 2 - bounds.top;
    const x2 = end.left - bounds.left - 3;
    const y2 = (end.top + end.bottom) / 2 - bounds.top;
    const mid = (x1 + x2) / 2;
    const wire = document.createElementNS(svgNS, "path");
    wire.dataset.change = changeStyle(activeChange);
    wire.setAttribute("d", `M${x1},${y1} C${mid},${y1} ${mid},${y2} ${x2},${y2} M${x2-7},${y2-4} L${x2},${y2} L${x2-7},${y2+4}`);
    wires.push(wire);
  }
  overlay.replaceChildren(...wires);
}

function refreshConnections() {
  if (!pendingFrame) pendingFrame = requestAnimationFrame(drawConnections);
}

function showChangePaths(enabled) {
  showingChangePaths = enabled;
  treeView.hidden = activeView !== "tree" || !activeChange;
  treeView.textContent = enabled ? "Browse trees" : "Show change paths";
  for (const side of sides) canvases[side].highlight(activeChange, activeTargets[side], enabled);
  refreshConnections();
}

function jumpToChange(change, side, path) {
  if (activeChange !== change) {
    for (const key of sides) canvases[key].resetContext();
  }
  activeChange = change || null;
  activeTargets = path ? { [side]: path } : {};
  showChangePaths(Boolean(activeChange));
  for (const [entry, row] of changeRows) {
    row.setAttribute("aria-current", String(entry === activeChange));
  }
  const activeRow = changeRows.get(activeChange);
  if (activeRow) {
    for (let group = activeRow.closest("details"); group; group = group.parentElement.closest("details")) {
      group.open = true;
    }
    if (path) activeRow.scrollIntoView({ block: "nearest" });
  }
}

function changeRow(change, files = []) {
  const kind = changeKind(change);
  const row = document.createElement(kind === "Split" ? "div" : "button");
  row.className = "change";
  row.dataset.change = changeStyle(change);
  const label = document.createElement("span");
  label.className = "change-kind";
  label.textContent = kind;
  row.append(label);
  for (const side of sides) {
    for (const path of changePaths(change, side)) {
      if (side === "after" && kind === "Edited") continue;
      const part = document.createElement("span");
      part.className = "change-path";
      const symbol = parseSymbolPath(path);
      const fullPath = files.includes(symbol?.[1] || path) ? symbol?.[2] || "File" : displayPath(path);
      const prefix = kind === "Moved" || kind === "Split" ? (side === "before" ? "From " : "To ") : "";
      if (kind === "Split") {
        const button = document.createElement("button");
        button.type = "button";
        button.textContent = prefix + fullPath;
        button.onclick = () => jumpToChange(change, side, path);
        part.append(button);
      } else {
        part.textContent = prefix + fullPath;
      }
      row.append(part);
    }
  }
  if (kind !== "Split") {
    row.type = "button";
    if (files.length) {
      row.setAttribute("aria-label", [kind, ...new Set(sides.flatMap(side =>
        changePaths(change, side).map(displayPath)))].join(" "));
    }
    row.onclick = () => jumpToChange(change);
  }
  changeRows.set(change, row);
  return row;
}

function renderChangeList(changes) {
  const previouslyOpen = new Set([...changeList.querySelectorAll("details[open]")].map(group => group.dataset.group));
  const fileGroups = new Map();
  const ordered = [];
  changeRows.clear();
  for (const change of changes) {
    const files = [...new Set(sides.flatMap(side => changePaths(change, side)
      .map(path => canvases[side].filePath(path))))];
    if (files.includes(null)) {
      ordered.push(changeRow(change));
      continue;
    }
    const groupFiles = changeKind(change) === "Split" ? files.slice(0, 1) : files;
    const key = JSON.stringify(groupFiles);
    if (!fileGroups.has(key)) {
      const group = { key, files: groupFiles, entries: [] };
      fileGroups.set(key, group);
      ordered.push(group);
    }
    fileGroups.get(key).entries.push(change);
  }

  function makeGroup(key, label, count, className) {
    const group = document.createElement("details");
    group.className = className;
    group.dataset.group = key;
    group.open = previouslyOpen.has(key);
    const summary = document.createElement("summary");
    summary.textContent = label;
    const total = document.createElement("span");
    total.className = "change-count";
    total.textContent = count;
    summary.append(total);
    group.append(summary);
    return group;
  }

  changeList.replaceChildren(...ordered.map(group => {
    if (group instanceof HTMLElement) return group;
    const filePath = group.files[0];
    const fileEdit = group.entries.find(change => change.before === filePath && change.after === filePath);
    const details = group.entries.filter(change => change !== fileEdit);
    if (fileEdit && !details.length) return changeRow(fileEdit);
    const onlySymbols = details.every(change =>
      sides.every(side => changePaths(change, side).every(parseSymbolPath)));
    const edited = fileEdit || (group.files.length === 1 && onlySymbols);
    const file = makeGroup(group.key, group.files.join(" → "), details.length, "change-file");
    const summary = file.firstElementChild;
    if (edited) {
      const status = document.createElement("span");
      status.className = "change-file-status";
      status.dataset.change = "edited";
      status.textContent = "Edited";
      summary.insertBefore(status, summary.lastElementChild);
    }
    if (fileEdit) {
      changeRows.set(fileEdit, summary);
      summary.onclick = event => {
        if (file.open) return;
        event.preventDefault();
        jumpToChange(fileEdit);
      };
    }
    const kinds = new Map();
    for (const change of details) {
      const kind = changeKind(change);
      if (!kinds.has(kind)) kinds.set(kind, []);
      kinds.get(kind).push(change);
    }
    for (const [kind, entries] of kinds) {
      const label = edited && kind === "Edited" ? "Edited symbols" : kind;
      const type = makeGroup(group.key + kind, label, entries.length, "change-type");
      type.dataset.change = changeStyle(entries[0]);
      type.append(...entries.map(change => changeRow(change, group.files)));
      file.append(type);
    }
    return file;
  }));
}

function showComparison(next) {
  const previous = comparison;
  const previousChange = activeChange;
  comparison = next;
  document.getElementById("project").textContent = next.after.root.name + " / Layout comparison";
  document.title = next.title + " · Architecture Browser";
  document.getElementById("comparison-title").textContent = next.title;
  const newPlan = previous?.title !== next.title;
  const showSymbols = newPlan && next.changes.some(change =>
    sides.some(side => changePaths(change, side).some(parseSymbolPath)));
  for (const side of sides) canvases[side].load(next[side], next.changes, showSymbols);
  renderChangeList(next.changes);
  const matching = previousChange && next.changes.find(change =>
    change.before === previousChange.before && JSON.stringify(change.after) === JSON.stringify(previousChange.after));
  const preferredSide = matching && Object.keys(activeTargets)[0];
  const nextChange = matching || (newPlan ? next.changes[0] : null);
  jumpToChange(nextChange, preferredSide, preferredSide ? activeTargets[preferredSide] : undefined);
  if (activeView !== "tree") graphs.show(activeView, comparison);
}

if (initial.before) {
  document.body.classList.add("comparison-mode");
  comparisonPanel.hidden = false;
  overlay.hidden = false;
  for (const side of sides) {
    canvases[side] = createCanvas(side, (change, snapshot, path) => {
      if (change) jumpToChange(change, snapshot, path);
    }, cameraChanged, () => showChangePaths(false));
  }
  showComparison(initial);
  treeView.onclick = () => showChangePaths(!showingChangePaths);
  window.addEventListener("resize", () => {
    if (showingChangePaths) {
      for (const side of sides) canvases[side].fitTree();
    } else refreshConnections();
  });
  if (["http:", "https:"].includes(location.protocol)) {
    function connect() {
      const scheme = location.protocol === "https:" ? "wss:" : "ws:";
      const socket = new WebSocket(scheme + "//" + location.host + "/events");
      socket.onmessage = event => {
        const next = JSON.parse(event.data);
        const payload = JSON.stringify(next);
        if (payload === currentPayload) return;
        currentPayload = payload;
        showComparison(next);
        navigation.reset();
      };
      socket.onclose = () => setTimeout(connect, 1500);
    }
    connect();
  }
} else {
  const tree = createCanvas("tree", () => {}, cameraChanged);
  canvases.tree = tree;
  tree.searchBox.remove();
  document.title = initial.root.name + " · Architecture Browser";
  tree.load(initial);
}
navigation = createNavigationHistory(captureNavigation, restoreNavigation);
navigation.initialize();

createQuickOpen(() => {
  const side = comparison ? document.getElementById("graph-snapshot").value : "tree";
  return { inventory: comparison ? comparison[side] : initial, side, view: activeView };
}, (item, side) => {
  activateView(item.view);
  if (item.view === "tree") canvases[side].selectPath(item.id);
  else graphs.select(item.id);
  navigation.record();
});
