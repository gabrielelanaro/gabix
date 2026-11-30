"use strict";

function createMinimap(viewport, move, onPanEnd) {
  const map = document.createElement("canvas");
  map.className = "canvas-minimap";
  map.tabIndex = 0;
  map.setAttribute("role", "group");
  map.setAttribute("aria-label", "Minimap. Click or drag to move the canvas. Use arrow keys to pan.");
  map.title = "Minimap · click or drag to pan";
  map.hidden = true;
  viewport.append(map);
  const ink = map.getContext("2d");
  let boxes = [];
  let bounds;
  let transform;
  let pointer;
  let lastCamera;

  function paint(camera = lastCamera) {
    lastCamera = camera;
    if (!camera || !bounds || !map.clientWidth || !viewport.clientWidth) return;
    const width = map.clientWidth;
    const height = map.clientHeight;
    const ratio = window.devicePixelRatio || 1;
    if (map.width !== Math.round(width * ratio)) map.width = Math.round(width * ratio);
    if (map.height !== Math.round(height * ratio)) map.height = Math.round(height * ratio);
    ink.setTransform(ratio, 0, 0, ratio, 0, 0);
    ink.clearRect(0, 0, width, height);
    const scale = Math.min((width - 12) / bounds.width, (height - 12) / bounds.height);
    const x = (width - bounds.width * scale) / 2 - bounds.x * scale;
    const y = (height - bounds.height * scale) / 2 - bounds.y * scale;
    transform = { x, y, scale };
    for (const box of boxes) {
      const rectangle = [x + box.x * scale, y + box.y * scale,
        Math.max(1, box.width * scale), Math.max(1, box.height * scale)];
      ink.fillStyle = box.outline ? "#dce7dc" : box.active ? "#21694e" : "#8aa496";
      ink.fillRect(...rectangle);
      if (box.outline) {
        ink.strokeStyle = "#879f91";
        ink.lineWidth = 1;
        ink.strokeRect(...rectangle);
      }
    }
    const left = x - camera.x / camera.scale * scale;
    const top = y - camera.y / camera.scale * scale;
    const viewWidth = viewport.clientWidth / camera.scale * scale;
    const viewHeight = viewport.clientHeight / camera.scale * scale;
    // Clamp the viewport indicator to the map edge when the canvas is panned beyond the diagram.
    const visibleLeft = Math.max(1, Math.min(width - 3, left));
    const visibleTop = Math.max(1, Math.min(height - 3, top));
    const visibleRight = Math.max(visibleLeft + 2, Math.min(width - 1, left + viewWidth));
    const visibleBottom = Math.max(visibleTop + 2, Math.min(height - 1, top + viewHeight));
    const windowRect = [visibleLeft, visibleTop, visibleRight - visibleLeft, visibleBottom - visibleTop];
    ink.fillStyle = "#225c3f19";
    ink.fillRect(...windowRect);
    ink.strokeStyle = "#205f49";
    ink.lineWidth = 1.4;
    ink.strokeRect(...windowRect);
  }

  function pan(event) {
    if (!transform) return;
    const rectangle = map.getBoundingClientRect();
    move((event.clientX - rectangle.left - map.clientLeft - transform.x) / transform.scale,
         (event.clientY - rectangle.top - map.clientTop - transform.y) / transform.scale);
  }

  map.addEventListener("pointerdown", event => {
    if (event.button !== 0) return;
    event.stopPropagation();
    pointer = event.pointerId;
    viewport.classList.add("dragging");
    map.setPointerCapture(pointer);
    pan(event);
  });
  map.addEventListener("pointermove", event => {
    if (event.pointerId === pointer) pan(event);
  });
  map.addEventListener("lostpointercapture", () => {
    pointer = undefined;
    viewport.classList.remove("dragging");
    onPanEnd();
  });
  map.addEventListener("keydown", event => {
    const direction = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[event.key];
    if (!direction || !lastCamera) return;
    event.preventDefault();
    const { x, y, scale } = lastCamera;
    move((viewport.clientWidth / 2 - x + 70 * direction[0]) / scale,
         (viewport.clientHeight / 2 - y + 70 * direction[1]) / scale);
  });

  new ResizeObserver(() => paint()).observe(map);

  return {
    paint,
    setScene(items) {
      boxes = items;
      map.hidden = !items.length;
      if (!items.length) {
        bounds = transform = undefined;
        return;
      }
      const x = Math.min(...items.map(box => box.x));
      const y = Math.min(...items.map(box => box.y));
      bounds = {
        x, y,
        width: Math.max(...items.map(box => box.x + box.width)) - x,
        height: Math.max(...items.map(box => box.y + box.height)) - y
      };
      paint();
    }
  };
}
