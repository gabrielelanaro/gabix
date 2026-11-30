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

function createGraphView() {
  let payload;
  let activeView;
  let diagramBounds;
  const graphView = document.getElementById("graph-view");
  const graphSearch = document.getElementById("graph-search");
  const graphChoice = document.getElementById("graph-choice");
  const graphSnapshot = document.getElementById("graph-snapshot");
  const graphContent = document.getElementById("graph-content");
  const graphCoverage = document.getElementById("graph-coverage");
  const graphEmpty = document.getElementById("graph-empty");
  const viewport = document.getElementById("graph-viewport");
  const part = key => viewport.querySelector(`[data-part="${key}"]`);
  const camera = createCamera(viewport, graphContent, {
    zoom: part("zoom"), zoomIn: part("zoom-in"), zoomOut: part("zoom-out"), fit: part("fit")
  }, fitGraph);
  const graphSelection = new Map();
  const callOrder = new WeakMap();
  const selectionKey = () => activeView + "/" + (payload.before ? graphSnapshot.value : "tree");

  function fitGraph() {
    if (diagramBounds && viewport.clientWidth && viewport.clientHeight) camera.fitBounds(diagramBounds);
  }

  new ResizeObserver(fitGraph).observe(viewport);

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
    heading.append(graphText("small", node.kind), graphText("strong", node.name));
    const details = graphText("span", "", "graph-card-details");
    for (const signature of [node.signature, ...(node.members || [])]) {
      if (signature) details.append(graphText("code", signature));
    }
    if (selected && node.unresolved_calls) {
      details.append(graphText("small", node.unresolved_calls + " unresolved call sites"));
    }
    card.append(heading, details);
    card.onclick = () => {
      if (selected) return;
      graphSelection.set(selectionKey(), node.id);
      graphSearch.value = "";
      render();
      graphContent.querySelector('[aria-current="true"]').focus({ preventScroll: true });
    };
    return card;
  }

  function position(element, { x, y }) {
    element.style.left = x + "px";
    element.style.top = y + "px";
  }

  function drawLinks(routes) {
    const links = document.createElementNS(svgNS, "svg");
    links.setAttribute("class", "graph-links");
    links.setAttribute("width", "1");
    links.setAttribute("height", "1");
    links.setAttribute("aria-hidden", "true");

    for (const { edge, points } of routes) {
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
      links.append(line, arrow);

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
        links.append(label);
      }
    }
    return links;
  }

  function render() {
    const snapshot = payload.before ? payload[graphSnapshot.value] : payload;
    const graphs = snapshot.rust_graphs;
    const graph = graphs?.[activeView];
    const calls = activeView === "calls";
    graphSnapshot.hidden = !payload.before;
    graphSearch.placeholder = calls ? "Find a function or method…" : "Find a type or trait…";
    graphSearch.disabled = graphChoice.disabled = !graph?.nodes.length;
    const terms = graphSearch.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (calls && graph && !callOrder.has(graph)) callOrder.set(graph, orderCallNodes(graph));
    const ordered = calls ? callOrder.get(graph) : graph?.nodes;
    const nodes = (ordered || []).filter(node =>
      terms.every(term => (node.name + " " + node.path + " " + (node.package || "")).toLowerCase().includes(term)));
    const connected = new Set((graph?.edges || []).flatMap(edge => [edge.from, edge.to]));
    const selected = nodes.find(node => node.id === graphSelection.get(selectionKey())) ||
      (calls ? nodes[0] : nodes.find(node => connected.has(node.id))) || nodes[0];
    graphChoice.replaceChildren(...nodes.map(node => new Option(node.name + " · " + node.path, node.id)));
    graphContent.replaceChildren();
    graphEmpty.hidden = Boolean(selected);
    diagramBounds = undefined;
    graphCoverage.textContent = graphs ? graphs.scanned_files + " Rust source files indexed" +
      (graphs.partial_files.length ? " · " + graphs.partial_files.length + " partially indexed" : "") : "";
    if (!selected) {
      graphEmpty.textContent = !graph ? "This snapshot has no extracted Rust graphs." :
        graph.nodes.length ? "No matching nodes." : "No Rust nodes were indexed.";
      return;
    }
    graphChoice.value = selected.id;
    if (calls) graphCoverage.textContent += " · statically matched calls";

    const edges = graph.edges.filter(edge => edge.from === selected.id || edge.to === selected.id);
    const neighborhood = new Set([selected.id, ...edges.flatMap(edge => [edge.from, edge.to])]);
    const cards = graph.nodes.filter(node => neighborhood.has(node.id)).map(node => {
      const relationships = edges.filter(edge => edge.from === node.id || edge.to === node.id).map(edge =>
        edge.label + " · " + edge.path + ":" + edge.lines.join(", "));
      const element = graphCard(node, node.id === selected.id, relationships);
      return { ...node, package: node.package || "Package unavailable", element };
    });
    graphContent.append(...cards.map(card => card.element));
    for (const card of cards) card.height = card.element.offsetHeight;
    const layout = layoutGraph(cards, edges, selected.id);

    for (const box of layout.packages) {
      const group = document.createElement("section");
      group.className = "graph-package";
      const packageLabel = graphText("h2", box.name);
      group.append(packageLabel);
      group.setAttribute("aria-label", box.name);
      position(group, box);
      group.style.width = box.width + "px";
      group.style.height = box.height + "px";
      for (const card of cards) {
        const point = layout.positions.get(card.id);
        if (point.package !== box) continue;
        position(card.element, { x: point.x - box.x - 1, y: point.y - box.y - 1 });
        group.append(card.element);
      }
      graphContent.append(group);
    }
    graphContent.append(drawLinks(layout.routes));
    diagramBounds = layout.bounds;
    fitGraph();
  }

  graphSearch.oninput = render;
  graphSnapshot.onchange = render;
  graphChoice.onchange = () => {
    graphSelection.set(selectionKey(), graphChoice.value);
    render();
  };

  return {
    element: graphView,
    show(view, data) {
      if (activeView !== view) graphSearch.value = "";
      activeView = view;
      payload = data;
      render();
    }
  };
}
