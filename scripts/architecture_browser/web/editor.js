"use strict";

const paneTemplate = document.getElementById("pane-template");
const panes = document.getElementById("panes");

function createCanvas(side, onSelect, onCamera, onBrowse) {
  const pane = paneTemplate.content.firstElementChild.cloneNode(true);
  const parts = new Map([...pane.querySelectorAll("[data-part]")].map(element => {
    const key = element.dataset.part;
    element.id = side + "-" + key;
    return [key, element];
  }));
  const $ = key => parts.get(key);
  pane.querySelector("label").htmlFor = $("search").id;
  $("search").setAttribute("aria-controls", $("results").id);
  if (side === "tree") {
    $("viewport").setAttribute("aria-describedby", $("hint").id);
  } else {
    $("pane-heading").textContent = side === "before" ? "Before" : "After";
    pane.setAttribute("aria-labelledby", $("pane-heading").id);
  }
  panes.append(pane);
  let report;
  let root;
  let selected;
  const viewport = $("viewport");
  const world = $("world");
  const measure = $("measure");
  const symbolFilter = $("symbol-filter");
  const activeCategory = () => measure.value === "layout" ? "layout" : symbolFilter.value;
  const number = new Intl.NumberFormat();
  const nodeWidth = 250;
  const nodeHeight = 42;
  const rowStep = 64;
  const indent = 18;
  const minimumZoom = 0.14;
  const maximumZoom = 2.8;

  const index = new Map();
  const parents = new Map();
  const buttons = new Map();
  const expanded = new Set();
  const contextExpanded = new Set();
  const camera = { x: 0, y: 0, scale: 1 };
  let positions = new Map();
  let changedPaths = new Map();
  let relatedPaths = new Set();
  let focusPaths = null;
  const pathView = () => Boolean(focusPaths);
  const openBranches = () => pathView() ? contextExpanded : expanded;
  const badge = $("diff-status");

  const isFolder = node => Boolean(node.children);
  const isSymbol = node => node.kind === "symbol";
  const kindOf = node => isSymbol(node) ? node.label :
    node.kind === "repository" ? "Nested repository" : isFolder(node) ? "Folder" : "File";
  const sourceLabel = node => node === root ? node.name + "/" : isSymbol(node) ?
    node.source + (Number.isInteger(node.line) ? ":" + node.line : " · " + node.name) :
    node.path + (isFolder(node) ? "/" : "");
  const childrenOf = node => Object.values(node.children || {}).sort((a, b) =>
    Number(isFolder(b)) - Number(isFolder(a)) || a.name.localeCompare(b.name, undefined, { numeric: true })
  );
  const symbolLabels = {
    all: ["public symbol", "public symbols"],
    functions: ["function", "functions"],
    types: ["type or class", "types and classes"]
  };
  const countLabel = (count, singular, plural = singular + "s") =>
    number.format(count) + " " + (count === 1 ? singular : plural);

  function indexTree(node, parent) {
    index.set(node.path, node);
    if (parent) parents.set(node.path, parent);
    if (isFolder(node)) {
      node.entries = childrenOf(node);
      node.directFolders = node.entries.filter(isFolder).length;
      node.directFiles = node.entries.length - node.directFolders;
    } else if (!isSymbol(node)) {
      node.entries = interfaceTree(node, node.path);
    }
    node.symbolTotal = Object.values(node.symbols || {}).reduce((total, count) => total + count, 0);
    for (const child of node.entries) indexTree(child, node);
  }

  function interfaceTree(file, mountPath) {
    const entries = [...(file.exports || []), ...(file.implementations || [])].map(item => ({
      ...item,
      kind: "symbol",
      source: file.path,
      path: mountPath + "/@" + item.category + "/" + item.name,
      entries: []
    }));
    const owners = new Map(entries.filter(item => item.category === "modules" || item.category === "types")
      .map(item => [item.name, item]));
    const roots = [];
    for (const item of entries) {
      const owner = owners.get(item.owner);
      if (owner) owner.entries.push(item);
      else roots.push(item);
    }
    return roots;
  }
  const scope = $("symbol-scope");
  scope.title = "Rust: module-level public declarations and re-export statements. " +
    "Python: explicit __all__ or public definitions and constants by name. " +
    "Each wildcard re-export is shown as one statement.";

  function snapshotDetails() {
    let context = side === "tree" ? "Git working tree" : "Layout comparison";
    if (typeof report.revision === "string") context = "Commit " + report.revision.slice(0, 7);
    if (side === "tree") document.getElementById("project").textContent = root.name + " / " + context;
    const coverage = report.symbol_coverage;
    const incomplete = coverage.incomplete_paths.length;
    scope.textContent = coverage.languages.join(" + ") + " file interfaces" +
      (incomplete ? " · " + countLabel(incomplete, "file") + " partially indexed" : "") +
      (coverage.languages.includes("Rust") ? "" : " · Rust parser unavailable");
  }

  function shownChildren(node) {
    if (isFolder(node)) return node.entries;
    const category = activeCategory();
    function matches(entry) {
      return entry.category === category || (category === "types" && entry.category === "implementations") ||
        entry.entries.some(matches) || Boolean(linkedModule(entry));
    }
    return category === "layout" || category === "all" ? node.entries :
      node.entries.filter(matches);
  }

  function linkedModule(node) {
    const file = index.get(node.module_file);
    if (!file?.exports?.length) return null;
    for (let ancestor = node; ancestor; ancestor = parents.get(ancestor.path)) {
      if ((ancestor.source || ancestor.path) === file.path) return null;
    }
    const category = activeCategory();
    return category === "layout" || category === "all" ||
      file.exports.some(item => item.category === category || item.module_file) ? file : null;
  }

  function loadLinkedModule(node, file) {
    if (node.linkLoaded) return;
    node.linkLoaded = true;
    node.entries.push(...interfaceTree(file, node.path));
    for (const child of node.entries) indexTree(child, node);
  }

  function arrange() {
    const layout = new Map();
    const focused = pathView();
    let row = 0;
    function visit(node, depth, parent) {
      const point = { node, parent, x: depth * indent, y: row++ * rowStep };
      layout.set(node.path, point);
      const open = openBranches().has(node.path);
      const children = open ? shownChildren(node) : [];
      if (focused) {
        // Keep the changed paths ahead of optional branches so opening context leaves them in place.
        for (const child of node.entries) {
          if (focusPaths.has(child.path)) visit(child, depth + 1, point);
        }
      }
      for (const child of children) {
        if (!focused || !focusPaths.has(child.path)) visit(child, depth + 1, point);
      }
    }
    visit(root, 0, null);
    return layout;
  }

  function icon(kind) {
    const paths = {
      folder: "M2.5 6h7l2.5 2.5h9.5v10h-19z",
      file: "M6 3h8l4 4v14H6z M14 3v5h4 M9 12h6m-6 4h6",
      functions: "M12 4h-1c-2 0-3 2-3.5 4L5 19H3m2-8h7m3 2 5 5m0-5-5 5",
      modules: "M3 4h18v16H3zM3 9h18M9 9v11m0-5h12",
      types: "m12 3 8 4.5v9L12 21l-8-4.5v-9zM4 7.5l8 4.5 8-4.5M12 12v9",
      constants: "M8 4 6 20m10-16-2 16M4 9h16M3 15h16",
      macros: "m13 2-8 11h6l-1 9 9-12h-6z",
      members: "M5 4v13h5M5 8h5m0-3h9v6h-9zm0 9h9v6h-9z",
      reexports: "M13 4h7v7m0-7-9 9m9 1v6H4V4h6",
      implementations: "M4 6h6v6H4zM14 12h6v6h-6zM10 9h7v3m-2-2 2 2 2-2",
      nested: "M3 6h7l2 2h9v11H3z M9 14h6",
      chevron: "m9 5 7 7-7 7"
    };
    const svg = document.createElementNS(svgNS, "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    const path = document.createElementNS(svgNS, "path");
    path.setAttribute("d", paths[kind]);
    path.setAttribute("stroke", "currentColor");
    path.setAttribute("stroke-width", "1.7");
    path.setAttribute("stroke-linecap", "round");
    path.setAttribute("stroke-linejoin", "round");
    path.setAttribute("fill", kind === "folder" ? "currentColor" : "none");
    svg.append(path);
    return svg;
  }

  function layoutSummary(node, compact) {
    if (!isFolder(node)) return Number.isInteger(node.lines) ? countLabel(node.lines, "line") : "";
    if (node.kind === "repository") return "";
    const directFiles = compact ? "file" : "direct file";
    const directFolders = compact ? "dir" : "direct folder";
    const total = compact ? number.format(node.files) + " total" : countLabel(node.files, "file") + " total";
    return [countLabel(node.directFiles, directFiles), countLabel(node.directFolders, directFolders), total].join(" · ");
  }

  function symbolCount(node) {
    const category = activeCategory();
    return category === "all" ? node.symbolTotal : node.symbols?.[category] || 0;
  }

  function heatValue(node) {
    if (node.kind === "repository" || isSymbol(node)) return 0;
    if (measure.value === "layout") return isFolder(node) ? node.files : node.lines || 0;
    return symbolCount(node);
  }

  function heatLevel(node, maxima) {
    const value = heatValue(node);
    const parent = parents.get(node.path);
    if (!value || !parent) return 0;
    const folder = isFolder(node);
    const group = parent.path + (folder ? "/folder" : "/file");
    if (!maxima.has(group)) {
      const maximum = parent.entries.reduce((max, entry) =>
        isFolder(entry) === folder ? Math.max(max, heatValue(entry)) : max, 0);
      maxima.set(group, maximum);
    }
    return Math.ceil(4 * value / maxima.get(group));
  }

  function symbolSummary(node) {
    if (!node.symbols || node.kind === "repository") return "";
    return countLabel(symbolCount(node), ...symbolLabels[activeCategory()]);
  }

  function updateNodeSummary(button, node) {
    const layout = measure.value === "layout";
    const summarize = layout ? layoutSummary : symbolSummary;
    const change = changedPaths.get(node.path);
    const changeLabel = change ? changeKind(change) + " · " : "";
    let summary = [change && changeKind(change), summarize(node, true)].filter(Boolean).join(" · ");
    if (isSymbol(node)) {
      summary = change || node.category === "implementations" || !Number.isInteger(node.line)
        ? changeLabel + node.signature : node.label + " · line " + node.line;
    }
    button.querySelector(".summary").textContent = summary;
    const details = isSymbol(node) ? changeLabel + node.signature : summarize(node, false);
    button.title = [sourceLabel(node), details].filter(Boolean).join(" · ");
    if (details) button.setAttribute("aria-description", details);
    else button.removeAttribute("aria-description");
  }

  function select(node) {
    buttons.get(selected.path)?.setAttribute("aria-current", "false");
    selected = node;
    buttons.get(node.path)?.setAttribute("aria-current", "true");
    $("path").textContent = sourceLabel(node);
    const facts = [kindOf(node)];
    const change = changedPaths.get(node.path);
    if (change) facts.push(changeKind(change));
    if (isSymbol(node)) facts.push(node.signature);
    const layout = layoutSummary(node, false);
    if (layout) facts.push(layout);
    if (measure.value !== "layout") {
      const symbols = symbolSummary(node, false);
      if (symbols) facts.push(symbols);
    }
    $("facts").textContent = facts.join(" · ");
    const trait = index.get(node.trait_path);
    const link = $("trait-link");
    link.hidden = !trait;
    link.textContent = trait ? "Go to " + trait.name : "";
    link.onclick = trait ? () => goToNode(trait) : null;
  }

  function closestContainer(path) {
    const symbol = parseSymbolPath(path);
    if (symbol) {
      const [, file, name] = symbol;
      const ownerEnd = name.lastIndexOf("::");
      if (ownerEnd !== -1) {
        const owner = name.slice(0, ownerEnd);
        const type = index.get(file + "/@types/" + owner) || index.get(file + "/@modules/" + owner);
        if (type) return type;
      }
      const node = index.get(file);
      if (node && !isFolder(node)) return node;
      path = file;
    }
    while (path) {
      path = path.slice(0, Math.max(0, path.lastIndexOf("/")));
      const node = index.get(path);
      if (node && isFolder(node)) return node;
    }
    return root;
  }

  function nodeButton(node) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "node" + (node === root ? " root" : isFolder(node) ? "" : " file") +
      (isSymbol(node) ? " symbol" : "");
    button.style.width = nodeWidth + "px";
    button.style.height = nodeHeight + "px";
    button.setAttribute("aria-label", kindOf(node) + " " + node.name);
    const toggle = document.createElement("span");
    toggle.className = "toggle";
    toggle.append(icon("chevron"));
    const symbol = icon(isSymbol(node) ? node.category : node.kind === "repository" ? "nested" :
      isFolder(node) ? "folder" : "file");
    symbol.classList.add("icon");
    const label = document.createElement("span");
    label.className = "label";
    label.textContent = node.category === "implementations" ? "Implements " + node.trait
      : isSymbol(node) && node.owner
      ? node.name.slice(node.owner.length).replace(/^(::|\.)/, "")
      : node.name;
    const nameplate = document.createElement("span");
    nameplate.className = "nameplate";
    const summary = document.createElement("span");
    summary.className = "summary";
    summary.setAttribute("aria-hidden", "true");
    nameplate.append(label, summary);
    button.append(toggle, symbol, nameplate);
    button.addEventListener("click", () => {
      select(node);
      const target = linkedModule(node);
      if (target) loadLinkedModule(node, target);
      if (shownChildren(node).some(child => !pathView() || !focusPaths.has(child.path))) {
        const branches = openBranches();
        const opening = !branches.has(node.path);
        if (opening) branches.add(node.path);
        else branches.delete(node.path);
        render(node.path);
        if (opening && !pathView()) revealFirstChild(node);
      }
    });
    return button;
  }

  function render(anchor) {
    const before = positions.get(anchor);
    positions = arrange();
    const after = positions.get(anchor);
    if (before && after) {
      camera.x += (before.x - after.x) * camera.scale;
      camera.y += (before.y - after.y) * camera.scale;
    }
    for (const [path, button] of buttons) {
      if (!positions.has(path)) {
        button.remove();
        buttons.delete(path);
      }
    }
    const edges = document.createDocumentFragment();
    const newNodes = document.createDocumentFragment();
    const maxima = new Map();
    for (const [path, point] of positions) {
      const { node, parent, x, y } = point;
      if (parent) {
        const edge = document.createElementNS(svgNS, "path");
        const trunk = parent.x + 13;
        edge.setAttribute("d", `M${trunk},${parent.y + nodeHeight} V${y + nodeHeight / 2} H${x}`);
        if (!isFolder(node)) edge.classList.add("file-edge");
        edges.append(edge);
      }
      const button = buttons.get(path) || nodeButton(node);
      const change = changedPaths.get(path);
      if (change) button.dataset.change = changeStyle(change);
      button.classList.toggle("diff-related", relatedPaths.has(path));
      updateNodeSummary(button, node);
      const heat = heatLevel(node, maxima);
      if (heat) button.dataset.heat = heat;
      else delete button.dataset.heat;
      if (!buttons.has(path)) {
        buttons.set(path, button);
        newNodes.append(button);
      }
      button.style.transform = `translate(${x}px, ${y}px)`;
      const canExpand = shownChildren(node).some(child => !pathView() || !focusPaths.has(child.path)) ||
        Boolean(linkedModule(node));
      if (canExpand) {
        const open = openBranches().has(path);
        button.setAttribute("aria-expanded", String(open));
        if (pathView() && focusPaths.has(path)) {
          button.setAttribute("aria-description", open ? "Hide extra branches" : "Show extra branches");
        }
      }
      else button.removeAttribute("aria-expanded");
    }
    $("nodes").append(newNodes);
    // Reorder existing buttons as branches open so tab order follows the tree.
    const nodes = $("nodes");
    let next = nodes.firstElementChild;
    for (const path of positions.keys()) {
      const button = buttons.get(path);
      if (button === next) next = next.nextElementSibling;
      else nodes.insertBefore(button, next);
    }
    $("edges").replaceChildren(edges);
    const category = activeCategory();
    const metric = category === "layout" ? "Total files for folders, lines for files" :
      category === "all" ? "Public symbols" : symbolFilter.selectedOptions[0].textContent;
    $("heat-label").textContent = measure.value === "layout" ? "Folder totals · File lines" : "Within each branch";
    const heatDescription = metric + " · stronger color means a higher count among siblings of the same kind";
    $("heat-legend").title = heatDescription;
    $("heat-legend").setAttribute("aria-label", heatDescription);
    while (!positions.has(selected.path)) selected = parents.get(selected.path);
    select(selected);
    updateCamera();
  }

  function revealFirstChild(node) {
    const child = positions.get(shownChildren(node)[0]?.path);
    if (!child) return;
    const left = child.x * camera.scale + camera.x;
    const right = left + nodeWidth * camera.scale;
    const bottom = (child.y + nodeHeight) * camera.scale + camera.y;
    camera.x -= Math.max(0, right - viewport.clientWidth + 20);
    camera.y -= Math.max(0, bottom - viewport.clientHeight + 20);
    updateCamera();
  }

  function updateCamera() {
    world.style.transform = `translate(${camera.x}px, ${camera.y}px) scale(${camera.scale})`;
    const step = Math.max(12, 22 * camera.scale);
    viewport.style.setProperty("--step", step + "px");
    viewport.style.setProperty("--grid-x", camera.x % step + "px");
    viewport.style.setProperty("--grid-y", camera.y % step + "px");
    $("zoom").value = Math.round(camera.scale * 100) + "%";
    $("zoom-in").disabled = camera.scale >= maximumZoom;
    $("zoom-out").disabled = camera.scale <= minimumZoom;
    onCamera();
  }

  function zoomAt(next, x, y) {
    const scale = Math.max(minimumZoom, Math.min(maximumZoom, next));
    const ratio = scale / camera.scale;
    camera.x = x - (x - camera.x) * ratio;
    camera.y = y - (y - camera.y) * ratio;
    camera.scale = scale;
    updateCamera();
  }

  function zoomFromCenter(multiplier) {
    zoomAt(camera.scale * multiplier, viewport.clientWidth / 2, viewport.clientHeight / 2);
  }

  function fitTree(scaleFloor = minimumZoom) {
    let width = nodeWidth;
    let height = nodeHeight;
    for (const { x, y } of positions.values()) {
      width = Math.max(width, x + nodeWidth);
      height = Math.max(height, y + nodeHeight);
    }
    const margin = viewport.clientWidth < 560 ? 22 : 44;
    const availableWidth = Math.max(1, viewport.clientWidth - 2 * margin);
    const top = viewport.querySelector(".toolbar").offsetHeight + 22;
    const availableHeight = Math.max(1, viewport.clientHeight - top - 54);
    camera.scale = Math.max(scaleFloor, Math.min(1.12, availableWidth / width, availableHeight / height));
    camera.x = (viewport.clientWidth - width * camera.scale) / 2;
    camera.y = top + Math.max(0, (availableHeight - height * camera.scale) / 2);
    updateCamera();
  }

  const activePointers = new Map();
  const midpoint = ([a, b]) => ({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 });
  const distance = ([a, b]) => Math.hypot(a.x - b.x, a.y - b.y);
  const relativePoint = event => {
    const bounds = viewport.getBoundingClientRect();
    return { x: event.clientX - bounds.left, y: event.clientY - bounds.top };
  };

  viewport.addEventListener("pointerdown", event => {
    if (event.button > 1 || event.target.closest(".toolbar") ||
        event.button === 0 && event.target.closest(".node, .movement-endpoint") && !activePointers.size) return;
    event.preventDefault();
    viewport.focus({ preventScroll: true });
    viewport.setPointerCapture(event.pointerId);
    activePointers.set(event.pointerId, relativePoint(event));
    viewport.classList.add("dragging");
  });
  viewport.addEventListener("pointermove", event => {
    if (!activePointers.has(event.pointerId)) return;
    const before = [...activePointers.values()].slice(0, 2);
    activePointers.set(event.pointerId, relativePoint(event));
    const after = [...activePointers.values()].slice(0, 2);
    const from = before.length === 1 ? before[0] : midpoint(before);
    const to = after.length === 1 ? after[0] : midpoint(after);
    camera.x += to.x - from.x;
    camera.y += to.y - from.y;
    if (after.length === 2 && distance(before) > 0) {
      zoomAt(camera.scale * distance(after) / distance(before), to.x, to.y);
    } else {
      updateCamera();
    }
  });
  for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) {
    viewport.addEventListener(type, event => {
      activePointers.delete(event.pointerId);
      viewport.classList.toggle("dragging", activePointers.size > 0);
    });
  }
  viewport.addEventListener("wheel", event => {
    if (event.target.closest(".toolbar")) return;
    event.preventDefault();
    const unit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? viewport.clientHeight : 1;
    if (event.ctrlKey || event.metaKey) {
      const point = relativePoint(event);
      zoomAt(camera.scale * Math.exp(-event.deltaY * unit * .003), point.x, point.y);
    } else {
      camera.x -= (event.shiftKey && !event.deltaX ? event.deltaY : event.deltaX) * unit;
      camera.y -= (event.shiftKey && !event.deltaX ? 0 : event.deltaY) * unit;
      updateCamera();
    }
  }, { passive: false });

  viewport.addEventListener("keydown", event => {
    if (event.target !== viewport) return;
    const move = { ArrowLeft: [80, 0], ArrowRight: [-80, 0], ArrowUp: [0, 80], ArrowDown: [0, -80] }[event.key];
    if (move) {
      camera.x += move[0];
      camera.y += move[1];
      updateCamera();
    } else if (event.key === "+" || event.key === "=") zoomFromCenter(1.25);
    else if (event.key === "-") zoomFromCenter(0.8);
    else if (event.key === "Home") fitTree();
    else return;
    event.preventDefault();
  });
  $("zoom-in").onclick = () => zoomFromCenter(1.25);
  $("zoom-out").onclick = () => zoomFromCenter(0.8);
  $("fit").onclick = () => fitTree();
  function updateMeasure() {
    symbolFilter.hidden = scope.hidden = measure.value === "layout";
    render(isSymbol(selected) ? parents.get(selected.path).path : selected.path);
  }
  measure.onchange = updateMeasure;
  symbolFilter.onchange = updateMeasure;
  $("heat-style").onchange = event => {
    const style = event.target.value;
    viewport.dataset.heatStyle = style;
    $("heat-legend").hidden = style === "off";
  };

  viewport.addEventListener("focusin", event => {
    if (!event.target.matches(".node:focus-visible")) return;
    const bounds = viewport.getBoundingClientRect();
    const node = event.target.getBoundingClientRect();
    if (node.top >= bounds.top + 55 && node.bottom <= bounds.bottom - 12 &&
        node.left >= bounds.left + 12 && node.right <= bounds.right - 12) return;
    camera.x += (bounds.left + bounds.right - node.left - node.right) / 2;
    camera.y += (bounds.top + bounds.bottom - node.top - node.bottom) / 2;
    updateCamera();
  });

  const search = $("search");
  const searchBox = search.closest(".search");
  const results = $("results");

  function reveal(node, focus = true, showContext = false) {
    if (isSymbol(node) && !shownChildren(parents.get(node.path)).includes(node)) {
      symbolFilter.value = "all";
    }
    for (let parent = parents.get(node.path); parent; parent = parents.get(parent.path)) {
      expanded.add(parent.path);
    }
    buttons.get(selected.path)?.setAttribute("aria-current", "false");
    selected = node;
    render();
    const { x, y, parent } = positions.get(node.path);
    const left = showContext && parent ? parent.x : x;
    const span = x + nodeWidth - left;
    camera.scale = Math.min(Math.max(camera.scale, 0.85), Math.max(minimumZoom, (viewport.clientWidth - 28) / span));
    camera.x = viewport.clientWidth / 2 - (left + span / 2) * camera.scale;
    const top = viewport.querySelector(".toolbar").offsetHeight + 16;
    camera.y = (viewport.clientHeight + top) / 2 - (y + nodeHeight / 2) * camera.scale;
    updateCamera();
    search.value = "";
    results.hidden = true;
    if (focus) buttons.get(node.path).focus({ preventScroll: true });
  }

  function goToNode(node) {
    const change = changedPaths.get(node.path);
    if (change) {
      onSelect(change, side, node.path);
      buttons.get(node.path)?.focus({ preventScroll: true });
    } else {
      if (pathView() && !positions.has(node.path)) onBrowse();
      reveal(node);
    }
  }

  function showResults() {
    const terms = search.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    results.replaceChildren();
    results.hidden = !terms.length;
    if (!terms.length) return;
    const matches = [...index.values()].filter(node => !isSymbol(node) || node.path.startsWith(node.source + "/@"))
      .map(node => {
        const name = node.name.toLowerCase();
        const path = displayPath(node.path).toLowerCase();
        const scores = terms.map(term => Math.max(fuzzyScore(term, name), fuzzyScore(term, path) - 15));
        return { node, score: scores.every(score => score > 0) ? scores.reduce((sum, score) => sum + score, 0) : 0 };
      }).filter(match => match.score)
      .sort((a, b) => b.score - a.score || a.node.path.length - b.node.path.length ||
        a.node.path.localeCompare(b.node.path))
      .map(match => match.node);
    for (const node of matches.slice(0, 8)) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "result";
      button.textContent = kindOf(node) + " · " + node.name;
      const path = document.createElement("small");
      path.textContent = sourceLabel(node);
      button.append(path);
      button.onclick = () => goToNode(node);
      results.append(button);
    }
    if (!matches.length) {
      const empty = document.createElement("p");
      empty.className = "empty-result";
      empty.textContent = "No matching paths or symbols";
      results.append(empty);
    }
  }
  search.addEventListener("input", showResults);
  search.addEventListener("focus", showResults);
  searchBox.addEventListener("keydown", event => {
    if (event.key === "Escape") {
      search.focus();
      results.hidden = true;
      event.preventDefault();
    } else if (event.target === search && event.key === "Enter" && !results.hidden) {
      results.querySelector("button")?.click();
      event.preventDefault();
    } else if (["ArrowDown", "ArrowUp"].includes(event.key) && !results.hidden) {
      const buttons = [...results.querySelectorAll("button")];
      const next = buttons.indexOf(event.target) + (event.key === "ArrowDown" ? 1 : -1);
      (next < 0 || !buttons.length ? search : buttons[Math.min(next, buttons.length - 1)]).focus();
      event.preventDefault();
    }
  });
  searchBox.addEventListener("focusout", event => {
    if (!searchBox.contains(event.relatedTarget)) results.hidden = true;
  });
  document.addEventListener("pointerdown", event => {
    if (!event.target.closest(".search")) results.hidden = true;
  });

  function load(snapshot, changes = [], showSymbols = false) {
    const previousPath = selected?.path;
    report = snapshot;
    root = report.root;
    expanded.add(root.path);
    buttons.clear();
    index.clear();
    parents.clear();
    $("nodes").replaceChildren();
    indexTree(root);
    snapshotDetails();
    selected = index.get(previousPath) || root;
    changedPaths = new Map();
    // The first listed operation owns the marker when changes share an endpoint.
    for (const change of changes) {
      for (const path of changePaths(change, side)) {
        if (!changedPaths.has(path)) changedPaths.set(path, change);
      }
    }
    if (showSymbols) {
      measure.value = "symbols";
      symbolFilter.value = "all";
      symbolFilter.hidden = scope.hidden = false;
    }
    results.hidden = true;
    render();
    if (!previousPath) fitTree(viewport.clientWidth < 560 ? 0.67 : 0.84);
  }

  function highlight(change, preferred, focused) {
    const paths = changePaths(change, side);
    relatedPaths = new Set(paths);
    focusPaths = focused ? new Set() : null;
    badge.hidden = !change;
    if (!change) {
      render();
      return;
    }
    badge.dataset.change = changeStyle(change);
    badge.textContent = paths.length ? changeKind(change) :
      side === "before" ? "Absent in Before" :
      change.operation === "make-private" ? "Outside public interface" : "Absent in After";
    const opposite = changePaths(change, side === "before" ? "after" : "before")[0];
    const target = index.get(preferred) || index.get(paths[0]) || closestContainer(opposite);
    if (pathView()) {
      for (const endpoint of [...paths.map(path => index.get(path)), target]) {
        for (let node = endpoint; node; node = parents.get(node.path)) focusPaths.add(node.path);
      }
      buttons.get(selected.path)?.setAttribute("aria-current", "false");
      selected = target;
      render();
      fitTree();
    } else {
      for (const path of paths) {
        for (let parent = parents.get(path); parent; parent = parents.get(parent.path)) expanded.add(parent.path);
      }
      reveal(target, false, true);
    }
  }

  function visibleNode(path) {
    const button = buttons.get(path);
    if (!button) return null;
    const box = button.getBoundingClientRect();
    const bounds = viewport.getBoundingClientRect();
    const toolbar = viewport.querySelector(".toolbar").getBoundingClientRect();
    return box.left >= bounds.left && box.right <= bounds.right &&
      box.top >= Math.max(bounds.top, toolbar.bottom) && box.bottom <= bounds.bottom ? box : null;
  }

  function filePath(path) {
    const node = index.get(path);
    if (!node) return null;
    if (isSymbol(node)) return node.source;
    return !isFolder(node) && node.kind !== "repository" ? node.path : null;
  }

  return { load, highlight, visibleNode, searchBox, fitTree, filePath, resetContext: () => contextExpanded.clear() };
}
