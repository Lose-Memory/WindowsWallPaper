import React from "react";
import { api, type CropPreview, type CropResult } from "../api";

/** 裁剪框（源图像素坐标，已按 EXIF 方向摆正）。 */
export interface CropRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export type CropRatio = "16:9" | "9:16";

export interface CropTarget {
  monitorName: string;
  path: string;
  /** 这块屏是竖屏（默认 9:16）还是横屏（默认 16:9）。 */
  portraitScreen: boolean;
}

/** 比例对应的数值。 */
export function ratioValue(ratio: CropRatio): number {
  return ratio === "16:9" ? 16 / 9 : 9 / 16;
}

/** 在给定图片尺寸里居中放一个最大、比例锁定的裁剪框。 */
export function centeredCrop(width: number, height: number, ratio: CropRatio): CropRect {
  const target = ratioValue(ratio);
  const aspect = width / height;
  let cropWidth: number;
  let cropHeight: number;
  if (aspect > target) {
    cropHeight = height;
    cropWidth = height * target;
  } else {
    cropWidth = width;
    cropHeight = width / target;
  }
  return {
    x: (width - cropWidth) / 2,
    y: (height - cropHeight) / 2,
    width: cropWidth,
    height: cropHeight,
  };
}

/** 移动裁剪框，夹在图片范围内。 */
export function moveCrop(rect: CropRect, dx: number, dy: number, width: number, height: number): CropRect {
  return {
    ...rect,
    x: Math.min(width - rect.width, Math.max(0, rect.x + dx)),
    y: Math.min(height - rect.height, Math.max(0, rect.y + dy)),
  };
}

export type CropHandle = "nw" | "ne" | "sw" | "se";

/**
 * 拖角缩放裁剪框（锁定比例，对角锚定）。
 * `dx, dy` 是相对按下时的源图像素位移。
 */
export function resizeCrop(
  rect: CropRect,
  handle: CropHandle,
  dx: number,
  dy: number,
  width: number,
  height: number,
): CropRect {
  return resizeCropForRatio(rect, handle, dx, dy, width, height);
}

/** 浮点裁剪框 → 后端要的整数像素矩形（保证不越界、宽高至少 1）。 */
export function roundCrop(rect: CropRect, imageWidth: number, imageHeight: number): CropRect {
  const x = Math.min(imageWidth - 1, Math.max(0, Math.round(rect.x)));
  const y = Math.min(imageHeight - 1, Math.max(0, Math.round(rect.y)));
  const width = Math.max(1, Math.min(imageWidth - x, Math.round(rect.width)));
  const height = Math.max(1, Math.min(imageHeight - y, Math.round(rect.height)));
  return { x, y, width, height };
}

/**
 * 裁剪弹窗（1.17.0）：只支持 16:9 / 9:16，横屏默认 16:9、竖屏默认 9:16，
 * 但可随时切换。裁剪框可拖动移动、拖四角缩放（比例锁定）。
 */
export function CropDialog({
  target,
  onClose,
  onSaved,
  notify,
}: {
  target: CropTarget;
  onClose: () => void;
  onSaved: (result: CropResult) => void;
  notify: (text: string, kind?: "ok" | "error") => void;
}) {
  const [ratio, setRatio] = React.useState<CropRatio>(target.portraitScreen ? "9:16" : "16:9");
  const [preview, setPreview] = React.useState<CropPreview | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [rect, setRect] = React.useState<CropRect | null>(null);
  const [saving, setSaving] = React.useState(false);
  const [dragging, setDragging] = React.useState(false);
  const stageRef = React.useRef<HTMLDivElement | null>(null);
  const [stageSize, setStageSize] = React.useState({ width: 0, height: 0 });
  const rectRef = React.useRef<CropRect | null>(null);
  const previewRef = React.useRef<CropPreview | null>(null);
  const stageSizeRef = React.useRef({ width: 0, height: 0 });
  const dragRef = React.useRef<{
    mode: "move" | CropHandle;
    startX: number;
    startY: number;
    startRect: CropRect;
    scale: number;
  } | null>(null);

  rectRef.current = rect;
  previewRef.current = preview;
  stageSizeRef.current = stageSize;

  React.useEffect(() => {
    let cancelled = false;
    setPreview(null);
    setError(null);
    setRect(null);
    api
      .wallpaperCropPreview(target.path)
      .then((result) => {
        if (cancelled) return;
        setPreview(result);
        setRect(centeredCrop(result.width, result.height, ratio));
      })
      .catch((cause: unknown) => {
        if (!cancelled) setError(String(cause));
      });
    return () => {
      cancelled = true;
    };
    // 只在换目标时重新取预览；比例切换在下面单独处理。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target.path]);

  React.useEffect(() => {
    const element = stageRef.current;
    if (!element) return;
    const update = () => setStageSize({ width: element.clientWidth, height: element.clientHeight });
    update();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(update);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  React.useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !saving) onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, saving]);

  // 拖动/缩放：统一挂 window 监听，指针移出弹窗也不会丢。
  React.useEffect(() => {
    const onMove = (event: PointerEvent) => {
      const drag = dragRef.current;
      const currentPreview = previewRef.current;
      if (!drag || !currentPreview) return;
      event.preventDefault();
      const dx = (event.clientX - drag.startX) / drag.scale;
      const dy = (event.clientY - drag.startY) / drag.scale;
      if (drag.mode === "move") {
        setRect(moveCrop(drag.startRect, dx, dy, currentPreview.width, currentPreview.height));
      } else {
        // 按按下时的比例缩放（锁比例）。
        const resized = resizeCrop(
          drag.startRect,
          drag.mode,
          dx,
          dy,
          currentPreview.width,
          currentPreview.height,
        );
        setRect(resized);
      }
    };
    const onUp = () => {
      if (dragRef.current) {
        dragRef.current = null;
        setDragging(false);
      }
    };
    window.addEventListener("pointermove", onMove, { passive: false });
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
    };
  }, []);

  const switchRatio = (next: CropRatio) => {
    if (next === ratio || saving) return;
    setRatio(next);
    if (preview) setRect(centeredCrop(preview.width, preview.height, next));
  };

  // 舞台里图片按 contain 完整显示后的内容矩形。
  const contentRect = React.useMemo(() => {
    if (!preview || stageSize.width <= 0 || stageSize.height <= 0) return null;
    const imageAspect = preview.width / preview.height;
    const stageAspect = stageSize.width / stageSize.height;
    let width: number;
    let height: number;
    if (imageAspect > stageAspect) {
      width = stageSize.width;
      height = stageSize.width / imageAspect;
    } else {
      height = stageSize.height;
      width = stageSize.height * imageAspect;
    }
    return {
      left: (stageSize.width - width) / 2,
      top: (stageSize.height - height) / 2,
      width,
      height,
    };
  }, [preview, stageSize]);

  const overlay = React.useMemo(() => {
    if (!rect || !preview || !contentRect) return null;
    const scale = contentRect.width / preview.width;
    return {
      left: contentRect.left + rect.x * scale,
      top: contentRect.top + rect.y * scale,
      width: rect.width * scale,
      height: rect.height * scale,
    };
  }, [rect, preview, contentRect]);

  const beginDrag = (event: React.PointerEvent<HTMLDivElement>) => {
    if (!rect || !preview || !contentRect || saving) return;
    if (event.button !== 0) return;
    const handle = (event.target as HTMLElement).dataset.handle as CropHandle | undefined;
    event.preventDefault();
    event.stopPropagation();
    dragRef.current = {
      mode: handle ?? "move",
      startX: event.clientX,
      startY: event.clientY,
      startRect: rect,
      scale: contentRect.width / preview.width,
    };
    setDragging(true);
  };

  const save = async () => {
    if (!rect || !preview || saving) return;
    setSaving(true);
    try {
      const finalRect = roundCrop(rect, preview.width, preview.height);
      const result = await api.wallpaperCrop(
        target.path,
        target.monitorName,
        finalRect.x,
        finalRect.y,
        finalRect.width,
        finalRect.height,
      );
      onSaved(result);
    } catch (cause) {
      notify(`裁剪失败：${String(cause)}`, "error");
    } finally {
      setSaving(false);
    }
  };

  return React.createElement(
    "div",
    {
      className: "wwp-crop-overlay",
      onPointerDown: (event: React.PointerEvent) => {
        if (event.target === event.currentTarget && !saving) onClose();
      },
    },
    React.createElement(
      "div",
      { className: "wwp-crop-dialog", role: "dialog", "aria-modal": true, "aria-label": "裁剪图像" },
      React.createElement(
        "div",
        { className: "wwp-crop-head" },
        React.createElement("span", { className: "wwp-crop-title" }, "裁剪"),
        React.createElement(
          "div",
          { className: "wwp-crop-ratios" },
          (["16:9", "9:16"] as CropRatio[]).map((option) =>
            React.createElement(
              "button",
              {
                key: option,
                className: option === ratio ? "wwp-btn wwp-btn-primary" : "wwp-btn wwp-btn-quiet",
                disabled: saving || !preview,
                onClick: () => switchRatio(option),
              },
              option,
            ),
          ),
        ),
        React.createElement("span", { className: "wwp-spacer" }),
        React.createElement(
          "span",
          { className: "wwp-crop-path wwp-path-ellipsis", title: target.path },
          target.path,
        ),
      ),
      React.createElement(
        "div",
        { className: "wwp-crop-stage", ref: stageRef },
        error
          ? React.createElement("div", { className: "wwp-error" }, `读取图片失败：${error}`)
          : !preview || !rect
            ? React.createElement("div", { className: "wwp-dim" }, "正在读取图片…")
            : React.createElement(
                React.Fragment,
                null,
                React.createElement("img", {
                  className: "wwp-crop-img",
                  src: preview.dataUrl,
                  alt: "待裁剪的图像",
                  draggable: false,
                }),
                overlay
                  ? React.createElement(
                      "div",
                      {
                        className: dragging ? "wwp-crop-box wwp-crop-box-dragging" : "wwp-crop-box",
                        style: {
                          left: `${overlay.left}px`,
                          top: `${overlay.top}px`,
                          width: `${overlay.width}px`,
                          height: `${overlay.height}px`,
                        },
                        onPointerDown: beginDrag,
                      },
                      (["nw", "ne", "sw", "se"] as CropHandle[]).map((handle) =>
                        React.createElement("span", {
                          key: handle,
                          className: `wwp-crop-handle wwp-crop-handle-${handle}`,
                          "data-handle": handle,
                        }),
                      ),
                    )
                  : null,
              ),
      ),
      React.createElement(
        "div",
        { className: "wwp-crop-foot" },
        React.createElement(
          "span",
          { className: "wwp-dim" },
          preview ? `${preview.width} × ${preview.height}` : "",
        ),
        React.createElement("span", { className: "wwp-spacer" }),
        React.createElement(
          "button",
          {
            className: "wwp-btn wwp-btn-quiet",
            disabled: saving,
            onClick: () => onClose(),
          },
          "取消",
        ),
        React.createElement(
          "button",
          {
            className: "wwp-btn wwp-btn-primary",
            disabled: saving || !rect || !preview,
            onClick: () => void save(),
          },
          saving ? "正在裁剪…" : "保存并退出",
        ),
      ),
    ),
  );
}

/**
 * 带显式比例参数的锁比例缩放（不用从 `rect` 反推比例，避免浮点误差累积）。
 * 实际比例取 `rect.width / rect.height` —— 矩形永远由 centeredCrop/resize 按比例构造。
 */
function resizeCropForRatio(
  rect: CropRect,
  handle: CropHandle,
  dx: number,
  dy: number,
  width: number,
  height: number,
): CropRect {
  const ratio = rect.width / rect.height;
  const signX = handle === "ne" || handle === "se" ? 1 : -1;
  const signY = handle === "sw" || handle === "se" ? 1 : -1;
  const anchorX = signX > 0 ? rect.x : rect.x + rect.width;
  const anchorY = signY > 0 ? rect.y : rect.y + rect.height;

  const rawWidth = rect.width + dx * signX;
  const rawHeight = rect.height + dy * signY;
  const wanted = Math.max(rawWidth, rawHeight * ratio);
  const maxWidthByX = signX > 0 ? width - anchorX : anchorX;
  const maxHeightByY = signY > 0 ? height - anchorY : anchorY;
  const maxWidth = Math.max(1, Math.min(maxWidthByX, maxHeightByY * ratio));
  const minWidth = Math.min(16, maxWidth);
  const nextWidth = Math.min(maxWidth, Math.max(minWidth, wanted));
  const nextHeight = nextWidth / ratio;
  return {
    x: signX > 0 ? anchorX : anchorX - nextWidth,
    y: signY > 0 ? anchorY : anchorY - nextHeight,
    width: nextWidth,
    height: nextHeight,
  };
}