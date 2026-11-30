"use strict";

function createGraphView() {
  let payload;
  let activeView;
  const graphView = document.getElementById("graph-view");
  const graphSearch = document.getElementById("graph-search");
  const graphChoice = document.getElementById("graph-choice");
  const graphSnapshot = document.getElementById("graph-snapshot");
  const graphContent = document.getElementById("graph-content");
  const graphCoverage = document.getElementById("graph-coverage");
  const graphSelection = new Map();
  const graphLinks = document.createElementNS(svgNS, "svg");
  graphLinks.classList.add("graph-links");
  graphLinks.setAttribute("aria-hidden", "true");

  function drawGraphLinks() {
    graphLinks.replaceChildren();
    const center = graphContent.querySelector(".graph-center .graph-card");
    if (!center || !graphLinks.getClientRects().length) return;
    const bounds = graphContent.getBoundingClientRect();
    for (const neighbor of graphContent.querySelectorAll("button.graph-card")) {
      const incoming = neighbor.dataset.direction === "incoming";
      const from = (incoming ? neighbor : center).getBoundingClientRect();
      const to = (incoming ? center : neighbor).getBoundingClientRect();
      const x1 = from.right - bounds.left;
      const x2 = to.left - bounds.left;
      const y1 = from.top + from.height / 2 - bounds.top;
      const y2 = to.top + to.height / 2 - bounds.top;
      const mid = (x1 + x2) / 2;
      const wire = document.createElementNS(svgNS, "path");
      wire.setAttribute("d", `M${x1},${y1} C${mid},${y1} ${mid},${y2} ${x2},${y2} m-6,-4 l6,4 -6,4`);
      graphLinks.append(wire);
    }
  }

  new ResizeObserver(drawGraphLinks).observe(graphContent);

  function graphText(tag, value) {
    const element = document.createElement(tag);
    element.textContent = value;
    return element;
  }

  function graphColumn(heading) {
    const column = document.createElement("section");
    column.className = "graph-column";
    column.append(graphText("h2", heading));
    return column;
  }

  function graphCard(node, heading, interactive = false) {
    const card = document.createElement(interactive ? "button" : "article");
    card.className = "graph-card";
    if (interactive) card.type = "button";
    card.append(graphText("small", heading), graphText("strong", node.name),
      graphText("small", node.path + ":" + node.line));
    return card;
  }

  function render() {
    const snapshot = payload.before ? payload[graphSnapshot.value] : payload;
    const graphs = snapshot.rust_graphs;
    const graph = graphs?.[activeView];
    const selectionKey = activeView + "/" + (payload.before ? graphSnapshot.value : "tree");
    const calls = activeView === "calls";
    graphSnapshot.hidden = !payload.before;
    graphSearch.placeholder = calls ? "Find a function or method…" : "Find a type or trait…";
    graphSearch.disabled = graphChoice.disabled = !graph?.nodes.length;
    const terms = graphSearch.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    const nodes = (graph?.nodes || []).filter(node =>
      terms.every(term => (node.name + " " + node.path).toLowerCase().includes(term)));
    const selected = nodes.find(node => node.id === graphSelection.get(selectionKey)) ||
      nodes.find(node => graph.edges.some(edge => edge.from === node.id)) || nodes[0];
    graphChoice.replaceChildren(...nodes.map(node => new Option(node.name + " · " + node.path, node.id)));
    graphContent.replaceChildren();
    graphCoverage.textContent = graphs ? graphs.scanned_files + " Rust source files indexed" +
      (graphs.partial_files.length ? " · " + graphs.partial_files.length + " partially indexed" : "") : "";
    if (!selected) {
      graphContent.append(graphText("p", !graph ? "This snapshot has no extracted Rust graphs." :
        graph.nodes.length ? "No matching nodes." : "No Rust nodes were indexed."));
      return;
    }
    graphChoice.value = selected.id;
    const indexed = new Map(graph.nodes.map(node => [node.id, node]));

    function neighbors(incoming) {
      const column = graphColumn(calls ? (incoming ? "Callers →" : "→ Callees") :
        (incoming ? "Incoming relationships →" : "→ Outgoing relationships"));
      const list = document.createElement("ul");
      const from = incoming ? "to" : "from";
      const to = incoming ? "from" : "to";
      for (const edge of graph.edges.filter(edge => edge[from] === selected.id)) {
        const neighbor = indexed.get(edge[to]);
        const card = graphCard(neighbor, edge.label, true);
        card.dataset.direction = incoming ? "incoming" : "outgoing";
        card.append(graphText("small", edge.path + ":" + edge.lines.join(", ")));
        card.onclick = () => {
          graphSelection.set(selectionKey, neighbor.id);
          graphSearch.value = "";
          render();
          graphChoice.focus();
        };
        const item = document.createElement("li");
        item.append(card);
        list.append(item);
      }
      column.append(list.childElementCount ? list : graphText("p", "None indexed"));
      return column;
    }

    const center = graphColumn(calls ? "Selected callable" : "Selected type");
    center.classList.add("graph-center");
    const card = graphCard(selected, selected.kind);
    card.append(graphText("code", selected.signature));
    if (selected.members?.length) {
      const list = document.createElement("ul");
      for (const signature of selected.members) {
        const item = document.createElement("li");
        item.append(graphText("code", signature));
        list.append(item);
      }
      card.append(list);
    }
    if (selected.unresolved_calls) {
      card.append(graphText("small", selected.unresolved_calls + " call sites without an indexed target"));
    }
    center.append(card);
    graphContent.append(neighbors(true), center, neighbors(false), graphLinks);
    drawGraphLinks();
    if (calls) graphCoverage.textContent += " · statically matched calls";
  }

  graphSearch.oninput = render;
  graphSnapshot.onchange = render;
  graphChoice.onchange = () => {
    graphSelection.set(activeView + "/" + (payload.before ? graphSnapshot.value : "tree"), graphChoice.value);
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
