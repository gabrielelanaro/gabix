"use strict";

const graphNodeWidth = 288;

function layoutGraph(cards, edges, selected) {
  const groups = new Map();
  const incoming = new Set(edges.filter(edge => edge.to === selected).map(edge => edge.from));
  const packagePadding = 28;
  const laneGap = 100;
  const nodeGap = 30;
  const packageGap = 105;
  const positions = new Map();
  const packages = [];

  for (const card of cards) {
    if (!groups.has(card.package)) groups.set(card.package, []);
    groups.get(card.package).push(card);
  }
  const selectedPackage = cards.find(card => card.id === selected).package;
  const order = group => group.name === selectedPackage ? 0 :
    group.cards.some(card => incoming.has(card.id)) ? -1 : 1;
  const ordered = Array.from(groups, ([name, cards]) => ({ name, cards }))
    .sort((a, b) => order(a) - order(b) || a.name.localeCompare(b.name));

  let left = 0;
  let maxHeight = 0;
  for (const group of ordered) {
    const grouped = new Map();
    for (const card of group.cards) {
      const lane = group.name !== selectedPackage || card.id === selected ? 0 : incoming.has(card.id) ? -1 : 1;
      if (!grouped.has(lane)) grouped.set(lane, []);
      grouped.get(lane).push(card);
    }
    const lanes = [...grouped.entries()].sort(([a], [b]) => a - b).map(([, cards]) => {
      cards.sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
      return { cards, height: cards.reduce((sum, item) => sum + item.height, -nodeGap) + cards.length * nodeGap };
    });
    const contentHeight = Math.max(...lanes.map(lane => lane.height));
    const width = 2 * packagePadding + lanes.length * graphNodeWidth + (lanes.length - 1) * laneGap;
    const height = 2 * packagePadding + contentHeight;
    const box = { name: group.name, x: left, y: 0, width, height };
    packages.push(box);
    maxHeight = Math.max(maxHeight, height);
    lanes.forEach((lane, column) => {
      let y = packagePadding + (contentHeight - lane.height) / 2;
      const x = left + packagePadding + column * (graphNodeWidth + laneGap);
      for (const card of lane.cards) {
        positions.set(card.id, { x, y, width: graphNodeWidth, height: card.height, package: box });
        y += card.height + nodeGap;
      }
    });
    left += width + packageGap;
  }

  for (const box of packages) box.y = (maxHeight - box.height) / 2;
  for (const point of positions.values()) point.y += point.package.y;

  const routes = [];
  let top = -30;
  for (const edge of edges) {
    const from = positions.get(edge.from);
    const to = positions.get(edge.to);
    const rightward = from.x <= to.x;
    const x1 = rightward ? from.x + from.width : from.x;
    const x2 = rightward ? to.x : to.x + to.width;
    const y1 = from.y + from.height / 2;
    const y2 = to.y + to.height / 2;
    const sign = rightward ? 1 : -1;
    const middle = (x1 + x2) / 2;
    let points = y1 === y2 ? [[x1, y1], [x2, y2]] :
      [[x1, y1], [middle, y1], [middle, y2], [x2, y2]];
    if (from === to) {
      const loopX = x1 + 18;
      points = [[x1, y1 - 9], [loopX, y1 - 9], [loopX, y1 + 9], [x1, y1 + 9]];
    } else if ([...positions.values()].some(box => box !== from && box !== to && crosses(points, box))) {
      const exit = channel(from.package, x1, sign);
      const entrance = channel(to.package, x2, -sign);
      points = [[x1, y1], [exit, y1], [exit, top], [entrance, top], [entrance, y2], [x2, y2]];
      top -= 22;
    }
    routes.push({ edge, points });
  }
  return { packages, positions, routes, bounds: { y: top, width: left - packageGap, height: maxHeight - top } };
}

function channel(box, port, direction) {
  const boundary = direction > 0 ? box.x + box.width : box.x;
  return Math.abs(boundary - port) <= 28 ? boundary + direction * 11 : port + direction * 14;
}

function crosses(points, box) {
  const right = box.x + box.width + 4;
  const bottom = box.y + box.height + 4;
  for (let i = 1; i < points.length; i++) {
    const [x1, y1] = points[i - 1];
    const [x2, y2] = points[i];
    if (Math.max(x1, x2) >= box.x - 4 && Math.min(x1, x2) <= right &&
        Math.max(y1, y2) >= box.y - 4 && Math.min(y1, y2) <= bottom) return true;
  }
  return false;
}
