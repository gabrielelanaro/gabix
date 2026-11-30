"use strict";

// Collapse recursive call groups, then rank each group after all of its callers.
function orderCallNodes({nodes, edges}) {
  const adjacency = () => new Map(nodes.map(node => [node.id, []]));
  const calls = adjacency();
  const callers = adjacency();
  for (const {from, to} of edges) {
    calls.get(from).push(to);
    callers.get(to).push(from);
  }

  // Kosaraju's two passes use explicit stacks for deep call chains.
  const seen = new Set();
  const finished = [];
  for (const {id} of nodes) {
    if (seen.has(id)) continue;
    const stack = [{id, next: 0}];
    seen.add(id);
    while (stack.length) {
      const frame = stack[stack.length - 1];
      const targets = calls.get(frame.id);
      if (frame.next === targets.length) {
        finished.push(frame.id);
        stack.pop();
        continue;
      }
      const target = targets[frame.next++];
      if (!seen.has(target)) {
        seen.add(target);
        stack.push({id: target, next: 0});
      }
    }
  }

  const groupOf = new Map();
  const groups = [];
  for (const id of finished.reverse()) {
    if (groupOf.has(id)) continue;
    const group = {targets: new Set(), incoming: 0, depth: 0};
    groups.push(group);
    const stack = [id];
    groupOf.set(id, group);
    while (stack.length) {
      for (const caller of callers.get(stack.pop())) {
        if (groupOf.has(caller)) continue;
        groupOf.set(caller, group);
        stack.push(caller);
      }
    }
  }

  for (const {from, to} of edges) {
    const source = groupOf.get(from);
    const target = groupOf.get(to);
    if (source !== target && !source.targets.has(target)) {
      source.targets.add(target);
      target.incoming++;
    }
  }
  const queue = groups.filter(group => group.incoming === 0);
  for (const source of queue) {
    for (const target of source.targets) {
      target.depth = Math.max(target.depth, source.depth + 1);
      if (--target.incoming === 0) queue.push(target);
    }
  }

  function depth(id) {
    return calls.get(id).length || callers.get(id).length ? groupOf.get(id).depth : Infinity;
  }
  return [...nodes].sort((a, b) => depth(a.id) - depth(b.id) ||
    calls.get(b.id).length - calls.get(a.id).length || a.id.localeCompare(b.id));
}

function createGraphView(onCamera) {
  let payload;
  let activeView;
  let diagramBounds;
  let diagramPositions = new Map();
  let currentRoot;
  let viewportSize;
  const graphView = document.getElementById("graph-view");
  const graphSearch = document.getElementById("graph-search");
  const graphChoice = document.getElementById("graph-choice");
  const fullSignatures = document.getElementById("graph-signatures");
  const graphSnapshot = document.getElementById("graph-snapshot");
  const graphContent = document.getElementById("graph-content");
  const graphEmpty = document.getElementById("graph-empty");
  const viewport = document.getElementById("graph-viewport");
  const part = key => viewport.querySelector(`[data-part="${key}"]`);
  const camera = createCamera(viewport, graphContent, {
    zoom: part("zoom"), zoomIn: part("zoom-in"), zoomOut: part("zoom-out"), fit: part("fit")
  }, fitGraph, () => onCamera(viewport));
  const graphSelection = new Map();
  const callOrder = new WeakMap();
  const graphExpansion = new Map();
  const graphActive = new Map();
  const selectionKey = () => activeView + "/" + (payload.before ? graphSnapshot.value : "tree");

  function fitGraph() {
    if (diagramBounds && viewport.clientWidth && viewport.clientHeight) camera.fitBounds(diagramBounds);
  }

  new ResizeObserver(() => {
    if (!viewport.clientWidth || !viewport.clientHeight) return;
    const size = viewport.clientWidth + "x" + viewport.clientHeight;
    if (viewportSize && viewportSize !== size) fitGraph();
    viewportSize = size;
  }).observe(viewport);

  function graphText(tag, value, className) {
    const element = document.createElement(tag);
    element.textContent = value;
    if (className) element.className = className;
    return element;
  }

  function graphCard(node, selected, relationships) {
    const card = document.createElement("button");
    card.type = "button";
    card.className = "graph-card";
    card.style.width = graphNodeWidth + "px";
    card.setAttribute("aria-current", String(selected));
    card.title = [node.path + ":" + node.line, ...relationships].join("\n");
    const heading = graphText("span", "", "graph-card-heading");
    const qualifiedName = node.qualified_name || node.name;
    const modulePrefix = node.module?.length ? node.module.join("::") + "::" : "";
    const titleName = qualifiedName.startsWith(modulePrefix) ? qualifiedName.slice(modulePrefix.length) : qualifiedName;
    const title = graphText("strong", titleName);
    const inlineSignature = !fullSignatures.checked && activeView === "calls" ? node.compact?.[0] : "";
    if (inlineSignature) title.append(graphText("span", inlineSignature, "graph-card-inline-signature"));
    if (node.entrypoint) heading.append(graphText("small", "Boot path"));
    else if (activeView === "types") heading.append(graphText("small", node.kind));
    heading.append(title);
    const details = graphText("span", "", "graph-card-details");
    const signatures = fullSignatures.checked ? [node.signature, ...(node.members || [])] :
      activeView === "types" ? (node.compact || []) : [];
    for (const signature of signatures) {
      if (signature) details.append(graphText("code", signature));
    }
    if (selected && fullSignatures.checked && node.unresolved_calls) {
      details.append(graphText("small", node.unresolved_calls + " unresolved call sites"));
    }
    card.append(heading);
    if (details.childElementCount) card.append(details);
    card.onclick = () => {
      if (activeView === "types" && !selected) {
        graphSelection.set(selectionKey(), node.id);
        graphSearch.value = "";
      }
      render(node.id);
      graphContent.querySelector('[aria-current="true"]').focus({ preventScroll: true });
    };
    return card;
  }

  function position(element, { x, y }) {
    element.style.left = x + "px";
    element.style.top = y + "px";
  }

  function drawLinks(routes, active) {
    const links = document.createElementNS(svgNS, "svg");
    links.setAttribute("class", "graph-links");
    links.setAttribute("width", "1");
    links.setAttribute("height", "1");
    links.setAttribute("aria-hidden", "true");
    const context = document.createElementNS(svgNS, "g");
    context.setAttribute("class", "graph-links-context");
    const focus = document.createElementNS(svgNS, "g");
    focus.setAttribute("class", "graph-links-focus");

    for (const { edge, points } of routes) {
      const layer = edge.from === active || edge.to === active ? focus : context;
      const line = document.createElementNS(svgNS, "path");
      line.dataset.relationship = edge.label;
      line.setAttribute("d", points.map(([x, y], index) => (index ? "L" : "M") + x + "," + y).join(" "));
      const [x, y] = points.at(-1);
      const direction = Math.sign(x - points.at(-2)[0]);
      const triangle = edge.label !== "calls";
      const base = x - direction * (triangle ? 10 : 7);
      const arrow = document.createElementNS(svgNS, "path");
      arrow.setAttribute("class", triangle ? "arrowhead hollow" : "arrowhead");
      arrow.setAttribute("d", `M${base},${y - 5} L${x},${y} L${base},${y + 5}${triangle ? " Z" : ""}`);
      layer.append(line, arrow);

      if (triangle) {
        let start = points[0], end = points[1];
        for (let i = 1; i < points.length; i++) {
          if (Math.abs(points[i][0] - points[i - 1][0]) > Math.abs(end[0] - start[0])) {
            start = points[i - 1];
            end = points[i];
          }
        }
        const label = document.createElementNS(svgNS, "text");
        label.setAttribute("x", (start[0] + end[0]) / 2);
        label.setAttribute("y", start[1] - 8);
        label.setAttribute("text-anchor", "middle");
        label.textContent = edge.label;
        layer.append(label);
      }
    }
    links.append(context, focus);
    return links;
  }

  function callNeighborhood(graph, selected, expanded) {
    const outgoing = new Map();
    const edges = new Set();
    const visible = new Set([selected]);
    for (const edge of graph.edges) {
      if (!outgoing.has(edge.from)) outgoing.set(edge.from, []);
      outgoing.get(edge.from).push(edge);
      if (edge.to === selected && edge.from !== selected) {
        edges.add(edge);
        visible.add(edge.from);
      }
    }
    // Set iteration visits newly revealed nodes once, including in recursive call chains.
    for (const id of visible) {
      if (!expanded.has(id)) continue;
      for (const edge of outgoing.get(id) || []) {
        edges.add(edge);
        visible.add(edge.to);
      }
    }
    return { edges: [...edges], outgoing };
  }

  const entryList = document.getElementById("entry-list");
  const entryChoice = document.getElementById("entry-choice");
  const callerList = document.getElementById("caller-list");
  const callerItems = document.getElementById("caller-items");

  function focusFunction(id) {
    graphSearch.value = "";
    graphSelection.set(selectionKey(), id);
    render(id);
  }

  entryChoice.onchange = () => {
    if (entryChoice.value) focusFunction(entryChoice.value);
  };

  function showCallers(graph, id) {
    const byId = new Map(graph.nodes.map(node => [node.id, node]));
    const active = byId.get(id);
    const incoming = graph.edges.filter(edge => edge.to === id);
    const others = active.other_callers || [];
    callerList.hidden = false;
    callerList.querySelector("summary").textContent = "Called by (" + (incoming.length + others.length) + ")";
    callerItems.replaceChildren();
    function row(name, source, target) {
      const item = graphText(target ? "button" : "div", name);
      if (target) {
        item.type = "button";
        item.onclick = () => focusFunction(target);
      }
      item.append(graphText("small", source));
      callerItems.append(item);
    }
    for (const edge of incoming) {
      const caller = byId.get(edge.from);
      row(caller.qualified_name || caller.name, edge.path +
        (edge.lines.length ? ":" + edge.lines.join(", ") : " · linked instruction"), caller.id);
    }
    for (const origin of others) row(origin, "Linked instruction");
    if (!incoming.length && !others.length) row("No known caller", "In the indexed builds");
    if (active.references?.length || active.other_references?.length) {
      callerItems.append(graphText("strong", "Function address used by"));
      for (const name of active.other_references || []) row(name, "Compiler-emitted function");
      for (const [source, line] of active.references || []) {
        const node = byId.get(source);
        row(node.qualified_name || node.name, node.path + (line ? ":" + line : ""), source);
      }
    }
  }

  function render(anchor) {
    const snapshot = payload.before ? payload[graphSnapshot.value] : payload;
    const graphs = snapshot.rust_graphs;
    const graph = graphs?.[activeView];
    const calls = activeView === "calls";
    graphSnapshot.hidden = !payload.before;
    graphSearch.placeholder = calls ? "Find a function or method…" : "Find a type or trait…";
    graphSearch.disabled = graphChoice.disabled = !graph?.nodes.length;
    const coverage = document.getElementById("call-coverage");
    coverage.hidden = !calls || !graph;
    if (!coverage.hidden) {
      const knownTargets = new Set(graph.edges.map(edge => edge.to));
      for (const node of graph.nodes) if (node.other_callers?.length) knownTargets.add(node.id);
      const source = graph.resolver === "rustc" ? "rustc" : "syntax";
      coverage.textContent = (graph.nodes.length - knownTargets.size) + " of " +
        graph.nodes.length + " functions have no known caller (" + source + ")";
    }
    entryList.hidden = !calls || !graph?.entries?.length;
    callerList.hidden = true;
    if (!entryList.hidden) {
      entryChoice.replaceChildren(new Option("Choose a build…", ""), ...graph.entries.map(entry => {
        const node = graph.nodes.find(n => n.id === entry.function);
        const label = entry.build + " · " + (entry.symbol || entry.address || "unknown") +
          (node && node.name !== entry.symbol ? " → " + node.name : "");
        const option = new Option(label, node?.id || "");
        option.disabled = !node;
        option.title = entry.address || "";
        return option;
      }));
    }
    const terms = graphSearch.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (calls && graph && !callOrder.has(graph)) callOrder.set(graph, orderCallNodes(graph));
    const ordered = calls ? callOrder.get(graph) : graph?.nodes;
    const nodes = (ordered || []).filter(node =>
      terms.every(term => ((node.qualified_name || node.name) + " " + node.path + " " +
        (node.package || "")).toLowerCase().includes(term)));
    const connected = new Set((graph?.edges || []).flatMap(edge => [edge.from, edge.to]));
    const selected = nodes.find(node => node.id === graphSelection.get(selectionKey())) ||
      (calls ? nodes[0] : nodes.find(node => connected.has(node.id))) || nodes[0];
    currentRoot = selected?.id || null;
    graphChoice.replaceChildren(...nodes.map(node => new Option((node.qualified_name || node.name) + " · " + node.path, node.id)));
    const oldPosition = diagramPositions.get(anchor);
    camera.stopPan();
    graphContent.replaceChildren();
    graphEmpty.hidden = Boolean(selected);
    diagramBounds = undefined;
    diagramPositions = new Map();
    if (!selected) {
      camera.setScene([]);
      graphEmpty.textContent = !graph ? "This snapshot has no extracted Rust graphs." :
        graph.nodes.length ? "No matching nodes." : "No Rust nodes were indexed.";
      return;
    }
    const key = selectionKey() + "/" + selected.id;
    if (!graphExpansion.has(key)) graphExpansion.set(key, new Set([selected.id]));
    const expanded = graphExpansion.get(key);
    const { edges, outgoing } = calls ? callNeighborhood(graph, selected.id, expanded) : {
      edges: graph.edges.filter(edge => edge.from === selected.id || edge.to === selected.id),
      outgoing: new Map()
    };
    const neighborhood = new Set([selected.id, ...edges.flatMap(edge => [edge.from, edge.to])]);
    const previousActive = graphActive.get(key);
    const active = neighborhood.has(anchor) ? anchor : neighborhood.has(previousActive) ? previousActive : selected.id;
    const prominent = new Set([active]);
    for (const edge of edges) {
      if (edge.from === active) prominent.add(edge.to);
      if (edge.to === active) prominent.add(edge.from);
    }
    graphActive.set(key, active);
    if (calls) showCallers(graph, active);
    graphChoice.value = nodes.some(node => node.id === active) ? active : selected.id;
    const controls = new Map();
    const visibleNodes = graph.nodes.filter(node => neighborhood.has(node.id));
    const cards = visibleNodes.map(node => {
      const relationships = edges.filter(edge => edge.from === node.id || edge.to === node.id).map(edge =>
        edge.label + " · " + edge.path + ":" + edge.lines.join(", "));
      const card = graphCard(node, node.id === active, relationships);
      const element = document.createElement("div");
      element.className = "graph-node";
      element.classList.toggle("graph-context-node", !prominent.has(node.id));
      element.append(card);
      if (outgoing.has(node.id)) {
        const toggle = document.createElement("button");
        toggle.type = "button";
        toggle.className = "graph-expand";
        const open = expanded.has(node.id);
        toggle.textContent = open ? "−" : "+";
        toggle.setAttribute("aria-expanded", String(open));
        const label = (open ? "Collapse" : "Expand") + " callees of " + (node.qualified_name || node.name);
        toggle.setAttribute("aria-label", label);
        toggle.title = label;
        toggle.onclick = () => {
          const keyboard = toggle.matches(":focus-visible");
          if (open) expanded.delete(node.id);
          else expanded.add(node.id);
          const rendered = render(node.id);
          if (keyboard) rendered?.get(node.id)?.focus({ preventScroll: true });
        };
        controls.set(node.id, toggle);
        element.append(toggle);
      }
      return { ...node, package: node.package || "Package unavailable", element, card };
    });
    graphContent.append(...cards.map(card => card.element));
    for (const card of cards) card.height = card.card.offsetHeight;
    const layout = layoutGraph(cards, edges, selected.id);

    const prominentGroups = new Set();
    for (const id of prominent) {
      for (let box = layout.positions.get(id).container; box; box = box.parent) prominentGroups.add(box);
    }
    const groups = new Map();
    for (const box of layout.containers) {
      const group = document.createElement("section");
      group.className = box.parent ? "graph-module" : "graph-package";
      group.classList.toggle("graph-context-group", !prominentGroups.has(box));
      group.append(graphText("h2", box.name));
      group.setAttribute("aria-label", box.name);
      const parent = box.parent;
      position(group, parent ? { x: box.x - parent.x - 1, y: box.y - parent.y - 1 } : box);
      group.style.width = box.width + "px";
      group.style.height = box.height + "px";
      groups.set(box, group);
      (groups.get(parent) || graphContent).append(group);
    }
    for (const card of cards) {
      const { x, y, container } = layout.positions.get(card.id);
      position(card.element, { x: x - container.x - 1, y: y - container.y - 1 });
      groups.get(container).append(card.element);
    }
    graphContent.append(drawLinks(layout.routes, active));
    diagramBounds = layout.bounds;
    diagramPositions = layout.positions;
    camera.setScene([
      ...layout.containers.map(box => ({ ...box, outline: true })),
      ...Array.from(layout.positions, ([id, box]) => ({ ...box, active: id === active }))
    ]);
    const newPosition = diagramPositions.get(anchor);
    if (oldPosition && newPosition) {
      camera.x += (oldPosition.x - newPosition.x) * camera.scale;
      camera.y += (oldPosition.y - newPosition.y) * camera.scale;
      camera.update();
    } else {
      fitGraph();
      if (camera.scale < 0.8) {
        camera.scale = 0.8;
        camera.centerOn(diagramPositions.get(active), false);
      }
    }
    if (newPosition) camera.centerOn(newPosition);
    return controls;
  }

  graphSearch.oninput = () => render();
  graphSnapshot.onchange = () => render();
  fullSignatures.onchange = () => render();
  graphChoice.onchange = () => {
    const id = graphChoice.value;
    graphSelection.set(selectionKey(), id);
    render(id);
  };

  return {
    element: graphView,
    snapshot() {
      const key = selectionKey() + "/" + currentRoot;
      return {
        root: currentRoot, active: graphActive.get(key) || null,
        expanded: [...(graphExpansion.get(key) || [])], search: graphSearch.value,
        side: graphSnapshot.value, full: fullSignatures.checked, camera: camera.snapshot()
      };
    },
    restore(state) {
      graphSnapshot.value = state.side;
      fullSignatures.checked = state.full;
      graphSearch.value = state.search;
      graphSelection.set(selectionKey(), state.root);
      const key = selectionKey() + "/" + state.root;
      graphExpansion.set(key, new Set(state.expanded));
      graphActive.set(key, state.active);
      render();
      camera.restore(state.camera);
    },
    show(view, data) {
      if (activeView !== view) graphSearch.value = "";
      activeView = view;
      payload = data;
      render();
    }
  };
}
