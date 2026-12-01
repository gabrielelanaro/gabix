"use strict";

const graphNodeWidth = 288;

function layoutGraph(cards, edges, selected) {
  const groups = new Map();
  const calls = edges.some(edge => edge.label === "calls");
  const orderedEdges = calls ? [...edges].sort((a, b) => a.path.localeCompare(b.path) ||
    a.lines[0] - b.lines[0] || (a.first_column || 0) - (b.first_column || 0) ||
    a.to.localeCompare(b.to)) : edges;
  const incoming = new Set(orderedEdges.filter(edge => edge.to === selected).map(edge => edge.from));
  const ranks = new Map([...incoming].map(id => [id, -1]));
  ranks.set(selected, 0);
  const outgoing = new Map();
  for (const edge of orderedEdges) {
    if (!outgoing.has(edge.from)) outgoing.set(edge.from, []);
    outgoing.get(edge.from).push(edge.to);
  }
  const reached = new Set([selected, ...incoming]);
  for (const id of reached) {
    for (const to of outgoing.get(id) || []) {
      if (reached.has(to)) continue;
      ranks.set(to, ranks.get(id) + 1);
      reached.add(to);
    }
  }
  const appearance = new Map([...reached].map((id, index) => [id, index]));
  const groupPadding = 26;
  const titleHeight = 26;
  const laneGap = 86;
  const rowGap = 28;
  const positions = new Map();
  const containers = [];

  for (const card of cards) {
    if (!groups.has(card.package)) groups.set(card.package, { name: card.package, modules: new Map(), cards: [] });
    let group = groups.get(card.package);
    for (const name of card.module || []) {
      if (!group.modules.has(name)) group.modules.set(name, { name, modules: new Map(), cards: [] });
      group = group.modules.get(name);
    }
    if (card.groupEndpoint) group.endpoint = card;
    else group.cards.push(card);
  }

  function pack(group) {
    const items = [
      ...group.cards.map(card => ({ id: card.id, name: card.name, width: graphNodeWidth, height: card.height,
        rank: ranks.get(card.id), order: appearance.get(card.id), hasSelection: card.id === selected })),
      ...Array.from(group.modules.values(), pack)
    ];
    const hasSelection = group.endpoint?.id === selected || items.some(item => item.hasSelection);
    const lanes = new Map();
    for (const item of items) {
      if (!lanes.has(item.rank)) lanes.set(item.rank, []);
      lanes.get(item.rank).push(item);
    }
    const columns = [...lanes].sort(([a], [b]) => a - b).map(([, column]) => {
      column.sort((a, b) => calls ? a.order - b.order : a.name.localeCompare(b.name));
      return {
        items: column,
        width: Math.max(...column.map(item => item.width)),
        height: column.reduce((total, item) => total + item.height, (column.length - 1) * rowGap)
      };
    });
    const contentHeight = Math.max(0, ...columns.map(column => column.height));
    const contentWidth = columns.reduce((total, column) => total + column.width,
      Math.max(0, columns.length - 1) * laneGap);
    const width = Math.max(group.endpoint ? graphNodeWidth : 0, contentWidth + 2 * groupPadding);
    const height = 2 * groupPadding + titleHeight + contentHeight;
    let left = groupPadding;
    for (const column of columns) {
      let top = groupPadding + titleHeight + (contentHeight - column.height) / 2;
      for (const item of column.items) {
        item.x = left + (column.width - item.width) / 2;
        item.y = top;
        top += item.height + rowGap;
      }
      left += column.width + laneGap;
    }
    return {
      name: group.name, endpoint: group.endpoint, items, width, height, hasSelection,
      rank: hasSelection ? 0 : Math.min(ranks.get(group.endpoint?.id) ?? Infinity, ...items.map(item => item.rank)),
      order: Math.min(appearance.get(group.endpoint?.id) ?? Infinity, ...items.map(item => item.order))
    };
  }

  function place(item, x, y, parent) {
    if (item.id) {
      positions.set(item.id, { x, y, width: item.width, height: item.height, container: parent });
      return;
    }
    const box = { name: item.name, endpoint: item.endpoint?.id, x, y: y + titleHeight, width: item.width, height: item.height - titleHeight, parent };
    containers.push(box);
    if (box.endpoint) {
      positions.set(box.endpoint, { x, y, width: graphNodeWidth, height: titleHeight, container: box });
    }
    for (const child of item.items) place(child, x + child.x, y + child.y, box);
  }

  // Apply the same rank-based columns to packages and to modules inside them.
  const scene = pack({ cards: [], modules: groups });
  for (const item of scene.items) place(item, item.x, item.y, null);

  const blockers = [...positions.values()].map(box => ({
    left: box.x - 7, right: box.x + box.width + 7,
    top: box.y - 7, bottom: box.y + box.height + 7
  }));
  const routes = edges.map(edge => ({
    edge, points: routeGraphEdge(positions.get(edge.from), positions.get(edge.to), blockers)
  }));
  const points = routes.flatMap(route => route.points);
  const x = Math.min(0, ...points.map(([x]) => x)) - 8;
  const y = Math.min(0, ...points.map(([, y]) => y)) - 8;
  const right = Math.max(scene.width, ...points.map(([x]) => x)) + 8;
  const bottom = Math.max(scene.height, ...points.map(([, y]) => y)) + 8;
  return { containers, positions, routes, bounds: { x, y, width: right - x, height: bottom - y } };
}

function routeGraphEdge(from, to, blockers) {
  const fromRight = from.x + from.width;
  const fromMiddle = from.y + from.height / 2;
  if (from === to) {
    const loopX = fromRight + 18;
    return [[fromRight, fromMiddle - 9], [loopX, fromMiddle - 9],
      [loopX, fromMiddle + 9], [fromRight, fromMiddle + 9]];
  }

  const overlappingColumns = from.x < to.x + to.width && to.x < fromRight;
  const goesRight = !overlappingColumns && from.x < to.x;
  const start = [goesRight || overlappingColumns ? fromRight : from.x, fromMiddle];
  const end = [goesRight ? to.x : to.x + to.width, to.y + to.height / 2];
  // Start outside the protected space around each card before looking for a route.
  const startPort = [start[0] + (goesRight || overlappingColumns ? 14 : -14), start[1]];
  const endPort = [end[0] + (goesRight ? -14 : 14), end[1]];
  const middle = (startPort[0] + endPort[0]) / 2;
  const direct = [startPort, [middle, startPort[1]], [middle, endPort[1]], endPort];
  const clear = (a, b) => blockers.every(box =>
    Math.max(a[0], b[0]) <= box.left || Math.min(a[0], b[0]) >= box.right ||
    Math.max(a[1], b[1]) <= box.top || Math.min(a[1], b[1]) >= box.bottom);
  const unobstructed = direct.slice(1).every((point, i) => clear(direct[i], point));
  const route = unobstructed ? direct : findWirePath(startPort, endPort, blockers, clear);
  return simplifyWire([start, ...(route || direct), end]);
}

function simplifyWire(points) {
  const route = [];
  for (const point of points) {
    const last = route.at(-1);
    if (last && last[0] === point[0] && last[1] === point[1]) continue;
    const before = route.at(-2);
    if (before && [0, 1].some(axis => {
      const along = 1 - axis;
      return before[axis] === last[axis] && last[axis] === point[axis] &&
        (last[along] - before[along]) * (point[along] - last[along]) >= 0;
    })) route.pop();
    route.push(point);
  }
  return route;
}

function findWirePath(start, end, blockers, clear) {
  // Build a sparse grid from the obstacle boundaries. Its size depends on
  // the visible cards, rather than on the pixel dimensions of the canvas.
  const xs = [...new Set([start[0], end[0], ...blockers.flatMap(box => [box.left, box.right])])].sort((a, b) => a - b);
  const ys = [...new Set([start[1], end[1], ...blockers.flatMap(box => [box.top, box.bottom])])].sort((a, b) => a - b);
  const tx = xs.indexOf(end[0]);
  const ty = ys.indexOf(end[1]);
  const queue = [];
  const best = new Map();
  function enqueue(x, y, axis, cost, previous) {
    const key = (y * xs.length + x) * 3 + axis;
    if (best.has(key) && best.get(key) <= cost) return;
    best.set(key, cost);
    const priority = cost + Math.abs(xs[x] - end[0]) + Math.abs(ys[y] - end[1]);
    const entry = { key, x, y, axis, cost, priority, previous };
    let index = queue.length;
    queue.push(entry);
    while (index > 0) {
      const parent = Math.floor((index - 1) / 2);
      if (queue[parent].priority <= priority) break;
      queue[index] = queue[parent];
      index = parent;
    }
    queue[index] = entry;
  }
  function dequeue() {
    const first = queue[0];
    const last = queue.pop();
    if (!queue.length) return first;
    let index = 0;
    while (index * 2 + 1 < queue.length) {
      let child = index * 2 + 1;
      if (child + 1 < queue.length && queue[child + 1].priority < queue[child].priority) child++;
      if (last.priority <= queue[child].priority) break;
      queue[index] = queue[child];
      index = child;
    }
    queue[index] = last;
    return first;
  }

  enqueue(xs.indexOf(start[0]), ys.indexOf(start[1]), 0, 0, null);
  while (queue.length) {
    const at = dequeue();
    if (at.cost !== best.get(at.key)) continue;
    if (at.x === tx && at.y === ty) {
      const points = [];
      for (let entry = at; entry; entry = entry.previous) points.push([xs[entry.x], ys[entry.y]]);
      return points.reverse();
    }
    for (const [dx, dy, axis] of [[1, 0, 1], [-1, 0, 1], [0, 1, 2], [0, -1, 2]]) {
      const x = at.x + dx;
      const y = at.y + dy;
      if (x < 0 || x >= xs.length || y < 0 || y >= ys.length) continue;
      const from = [xs[at.x], ys[at.y]];
      const to = [xs[x], ys[y]];
      if (!clear(from, to)) continue;
      const distance = Math.abs(from[0] - to[0]) + Math.abs(from[1] - to[1]);
      const bend = at.axis !== 0 && at.axis !== axis ? 24 : 0;
      enqueue(x, y, axis, at.cost + distance + bend, at);
    }
  }
  return null;
}
