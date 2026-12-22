import React from "react";
import { api, type ImageOffset } from "../api";
import { Tooltip } from "./Tooltip";

/** 预览框里的几何：图片内容在框中的位置 + 实际屏幕显示范围（1.17.0）。 */
interface RangeGeometry {
  content: { left: number; top: number; width: number; height: number };
  range: { left: number; top: number; width: number; height: number };
  /** 水平/垂直溢出比例（0 = 该方向没有可移动余量）。 */
  freeX: number;
  freeY: number;
  movable: boolean;
}

const clampOffset = (value: number) => Math.min(1, Math.max(0, value));

/**
 * 计算「实际屏幕显示范围」框的位置。
 *
 * 预览框固定 16:9、图片按 contain 完整显示；屏幕实际显示的是 Fill 裁切后
 * 的一块，长宽比 = 屏幕分辨率（横屏 16:9、竖屏 9:16）。偏移量 0.5 居中，
 * 0/1 贴左/右（或上/下），与后端 `wwp_core::offset` 同一套语义。
 */
export function computeRangeGeometry(
  frameWidth: number,
  frameHeight: number,
  imageWidth: number,
  imageHeight: number,
  screenWidth: number,
  screenHeight: number,
  fitMode: string,
  offset: ImageOffset,
): RangeGeometry | null {
  if (
    frameWidth <= 0 ||
    frameHeight <= 0 ||
    imageWidth <= 0 ||
    imageHeight <= 0 ||
    screenWidth <= 0 ||
    screenHeight <= 0
  ) {
    return null;
  }
  const frameAspect = frameWidth / frameHeight;
  const imageAspect = imageWidth / imageHeight;
  let contentWidth: number;
  let contentHeight: number;
  if (imageAspect > frameAspect) {
    contentWidth = frameWidth;
    contentHeight = frameWidth / imageAspect;
  } else {
    contentHeight = frameHeight;
    contentWidth = frameHeight * imageAspect;
  }
  const content = {
    left: (frameWidth - contentWidth) / 2,
    top: (frameHeight - contentHeight) / 2,
    width: contentWidth,
    height: contentHeight,
  };

  let visibleWidthFraction = 1;
  let visibleHeightFraction = 1;
  const screenAspect = screenWidth / screenHeight;
  if (fitMode === "fill") {
    if (imageAspect > screenAspect) {
      visibleWidthFraction = screenAspect / imageAspect;
    } else if (imageAspect < screenAspect) {
      visibleHeightFraction = imageAspect / screenAspect;
    }
  }
  const freeX = Math.max(0, 1 - visibleWidthFraction);
  const freeY = Math.max(0, 1 - visibleHeightFraction);
  const x = clampOffset(offset.x);
  const y = clampOffset(offset.y);
  const range = {
    left: content.left + content.width * freeX * x,
    top: content.top + content.height * freeY * y,
    width: content.width * visibleWidthFraction,
    height: content.height * visibleHeightFraction,
  };
  return {
    content,
    range,
    freeX,
    freeY,
    movable: fitMode === "fill" && (freeX > 1e-6 || freeY > 1e-6),
  };
}

/**
 * 一张壁纸的预览格：缩略图 + 一行路径。
 *
 * ## 为什么要有它（用户 2026-10 的要求）
 *
 * > 在播放页面的每块屏幕设置里，我希望可以展示当前各个屏幕播放的壁纸，
 * > 以及下一张即将切换的壁纸。
 *
 * 在此之前卡片上只有一行"当前显示：…\cover_0007.jpg"的路径文字——能看出文件名，
 * 但看不出那张图是什么样。现在"当前"与"下一张"各占一格，图片直接看得见，
 * 「下一张」那格还带倒计时。
 *
 * ## 缩略图为什么要按路径自己缓存
 *
 * 轮播状态是**每秒轮询**一次的（见 `PlaybackPage`），而拿到新状态就会重渲染。
 * 若每次渲染都调一次 `wallpaper_thumbnail`，后端每秒要为同一张图做四次查询
 * （两屏 × 当前/下一张），而且每换一次纸都会重新发一遍 base64（几十 KB）。
 *
 * 因此这里把"路径 → data URL"记在组件的 state 里，并且**只在路径变化时**才请求。
 * 图片按内容缓存在后端（`data/wallpaper-thumbs/`），因此同一张图即使跨越
 * "下一张 → 当前显示"也只压一次。
 *
 * ## 状态为什么要连路径一起记
 *
 * 直接把 data URL 存成一个字符串时，路径一变（换了下一张）会出现"新的还没回来，
 * 旧的还挂在屏幕上"——用户看到的是**上一张的预览配这一张的路径**，比空白更糟。
 * 因此这里存的是 `{ path, url }`，渲染时先确认它属于当前这个路径。
 */
export function WallpaperShot({
  label,
  badge,
  pausedTag,
  path,
  placeholder,
  tip,
  monitorName,
  screenWidth,
  screenHeight,
  fitMode,
  applyOnChange,
  interactive,
  refreshKey,
  notify,
  onOpen,
  onReveal,
  onCopyName,
}: {
  /** 左上角那一行小字：`当前显示` / `下一张`。 */
  label: string;
  /** 右上角的小字（「下一张」那格的倒计时）。 */
  badge?: string;
  /**
   * 倒计时旁边那个状态字样（「已暂停」）。
   *
   * 用户 2026-10 的要求："暂停计时时，能显示当前的倒计时具体数值，也就是暂停的
   * 字样不要覆盖数值，显示在旁边。"因此它是**独立一格**，与数值并排，
   * 而不是把数值替换掉（原来暂停时只显示"已暂停"，看不出还剩多久）。
   */
  pausedTag?: string;
  /** 这张图的完整路径。没有（尚未换过、不轮播、轮播没跑）时传 null。 */
  path: string | null;
  /** 没有图时显示在预览框里的短说明（一两个词，必须放得下一行）。 */
  placeholder: string;
  /** 悬浮在这格上时的说明（整段文字，见 `tooltip-texts.ts`）。 */
  tip?: string;
  /** 这块屏的真实显示器名（取景偏移按「屏幕 + 图片」存）。 */
  monitorName?: string;
  /** 这块屏的物理分辨率（决定实际显示范围的比例）。 */
  screenWidth?: number;
  screenHeight?: number;
  /** 当前播放列表的填充方式（只有 fill 会裁切、可移动）。 */
  fitMode?: string;
  /** 拖框/滚轮时是否立刻重画桌面（「当前显示」为真，「下一张」为假）。 */
  applyOnChange?: boolean;
  /** 是否允许拖动/滚轮（NSFW 模式等不显示当前轮播图时关闭）。 */
  interactive?: boolean;
  /** 变化时重新读取偏移（物理裁剪后偏移被重置，需要刷新）。 */
  refreshKey?: number;
  /** 保存偏移失败时浮出来的提示。 */
  notify?: (text: string, kind?: "ok" | "error") => void;
  /**
   * 单击**缩略图那张图**时做什么（用户 2026-10 的追加要求，见下面的说明）：
   *
   * - 「当前显示」那格 → 用系统默认看图程序打开这张图（看清它本身）；
   * - 「下一张」那格 → 立刻把这块屏切到这一张。
   */
  onOpen?: () => void;
  /**
   * 单击缩略图**下面那行路径**时做什么：在资源管理器里打开它所在的目录并选中它。
   *
   * 两格都是这一件事——路径那一行的含义到处都一样（"这张图在哪儿"），
   * 不再像以前那样随格子变化（"当前显示"复制路径、"下一张"切换壁纸）。
   */
  onReveal?: () => void;
  /**
   * **右键**单击下面那行路径时做什么：把这张图的**文件名（不含扩展名）**复制走。
   *
   * 用户 2026-10 的要求："当我点击预览图下方的文件名或者路经时，现在是打开要求的
   * 指定文件夹，我希望使用右键点击这个位置时，能够复制对应图像的文件名，
   * 只复制文件名即可，不需要后缀。"单击仍然是"打开所在文件夹并选中它"——
   * 两件事分别挂在左键与右键上，谁也不抢谁。
   */
  onCopyName?: () => void;
}) {
  const shot = useThumbnail(path, refreshKey);
  const frameRef = React.useRef<HTMLDivElement | null>(null);
  const [frameSize, setFrameSize] = React.useState({ width: 0, height: 0 });
  const [imageSize, setImageSize] = React.useState<{
    url: string;
    width: number;
    height: number;
  } | null>(null);
  const [offset, setOffset] = React.useState<ImageOffset>({ x: 0.5, y: 0.5 });
  const [dragging, setDragging] = React.useState(false);
  const offsetRef = React.useRef<ImageOffset>(offset);
  const dragRef = React.useRef<{
    pointerId: number;
    startX: number;
    startY: number;
    startOffset: ImageOffset;
    freeX: number;
    freeY: number;
    contentWidth: number;
    contentHeight: number;
  } | null>(null);
  const sendRef = React.useRef<{
    timer: number | null;
    inFlight: boolean;
    pending: ImageOffset | null;
  }>({ timer: null, inFlight: false, pending: null });

  // 观察预览框的实际尺寸（窗口缩放/布局变化时框也跟着变）。
  React.useEffect(() => {
    const element = frameRef.current;
    if (!element) return;
    const update = () =>
      setFrameSize({ width: element.clientWidth, height: element.clientHeight });
    update();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(update);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  // 路径/屏幕变化（或物理裁剪后 refreshKey 变）时读一次保存的偏移。
  React.useEffect(() => {
    if (!path || !monitorName) return;
    let cancelled = false;
    api
      .wallpaperOffsetGet(monitorName, path)
      .then((saved) => {
        if (cancelled || dragRef.current) return;
        const next = { x: clampOffset(saved.x), y: clampOffset(saved.y) };
        offsetRef.current = next;
        setOffset(next);
      })
      .catch((cause: unknown) => {
        void api.logDebug(`读取取景偏移失败（${path}）：${String(cause)}`);
      });
    return () => {
      cancelled = true;
    };
  }, [monitorName, path, refreshKey]);

  // 卸载时清掉尚未发出的定时器。
  React.useEffect(
    () => () => {
      if (sendRef.current.timer !== null) {
        window.clearTimeout(sendRef.current.timer);
        sendRef.current.timer = null;
      }
    },
    [],
  );

  // 把偏移发给后端：同一时刻只留一个请求在途，拖动/滚轮期间只保留最新值。
  // 这样桌面重画再慢也不会排队积压；最后一次位置一定发得出去。
  const scheduleSend = React.useCallback(
    (next: ImageOffset) => {
      if (!path || !monitorName) return;
      const state = sendRef.current;
      state.pending = next;
      if (state.inFlight || state.timer !== null) return;
      state.timer = window.setTimeout(() => {
        state.timer = null;
        const pending = state.pending;
        if (!pending) return;
        state.pending = null;
        state.inFlight = true;
        api
          .wallpaperOffsetSet(
            monitorName,
            path,
            pending.x,
            pending.y,
            Boolean(applyOnChange && interactive),
          )
          .catch((cause: unknown) => {
            void api.logError(`保存取景偏移失败（${path}）：${String(cause)}`);
            notify?.(`保存取景偏移失败：${String(cause)}`, "error");
          })
          .finally(() => {
            state.inFlight = false;
            if (state.pending) scheduleSend(state.pending);
          });
      }, 45);
    },
    [monitorName, path, applyOnChange, interactive, notify],
  );

  const applyOffset = React.useCallback(
    (next: ImageOffset) => {
      const clamped = { x: clampOffset(next.x), y: clampOffset(next.y) };
      offsetRef.current = clamped;
      setOffset(clamped);
      scheduleSend(clamped);
    },
    [scheduleSend],
  );

  const loadedImageSize =
    imageSize && shot.url && imageSize.url === shot.url ? imageSize : null;
  const geometry = loadedImageSize
    ? computeRangeGeometry(
        frameSize.width,
        frameSize.height,
        loadedImageSize.width,
        loadedImageSize.height,
        screenWidth ?? 0,
        screenHeight ?? 0,
        fitMode ?? "fill",
        offset,
      )
    : null;
  const canInteract = Boolean(
    geometry?.movable && interactive !== false && path && monitorName,
  );

  // 滚轮：必须用非被动监听才能 preventDefault（否则页面会跟着滚）。
  // 方向（用户规定）：普通滚轮上 → 图像左移/框右移，下反之；
  // Ctrl + 滚轮上 → 图像上移/框下移，下反之。
  React.useEffect(() => {
    const element = frameRef.current;
    if (!element || !canInteract) return;
    const onWheel = (event: WheelEvent) => {
      event.preventDefault();
      const direction = event.deltaY < 0 ? 1 : -1;
      const current = offsetRef.current;
      const step = 0.05;
      if (event.ctrlKey || event.metaKey) {
        applyOffset({ x: current.x, y: current.y + direction * step });
      } else {
        applyOffset({ x: current.x + direction * step, y: current.y });
      }
    };
    element.addEventListener("wheel", onWheel, { passive: false });
    return () => element.removeEventListener("wheel", onWheel);
  }, [canInteract, applyOffset]);

  const onRangePointerDown = (event: React.PointerEvent<HTMLDivElement>) => {
    if (!canInteract || !geometry || !loadedImageSize) return;
    if (event.button !== 0) return;
    event.preventDefault();
    event.stopPropagation();
    dragRef.current = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      startOffset: offsetRef.current,
      freeX: geometry.freeX,
      freeY: geometry.freeY,
      contentWidth: geometry.content.width,
      contentHeight: geometry.content.height,
    };
    setDragging(true);
    try {
      event.currentTarget.setPointerCapture(event.pointerId);
    } catch {
      // 合成事件（排版自检）没有活跃指针，捕获会抛 NotFoundError；不影响拖动逻辑。
    }
  };
  const onRangePointerMove = (event: React.PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    event.preventDefault();
    event.stopPropagation();
    const dx = event.clientX - drag.startX;
    const dy = event.clientY - drag.startY;
    const nextX =
      drag.freeX > 1e-6
        ? drag.startOffset.x + dx / (drag.contentWidth * drag.freeX)
        : drag.startOffset.x;
    const nextY =
      drag.freeY > 1e-6
        ? drag.startOffset.y + dy / (drag.contentHeight * drag.freeY)
        : drag.startOffset.y;
    applyOffset({ x: nextX, y: nextY });
  };
  const finishRangeDrag = (event: React.PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    dragRef.current = null;
    setDragging(false);
    try {
      if (event.currentTarget.hasPointerCapture(event.pointerId)) {
        event.currentTarget.releasePointerCapture(event.pointerId);
      }
    } catch {
      // 同上：合成事件不需要释放捕获。
    }
  };

  // 图片本身可点：「当前显示」那格是"打开看"，「下一张」那格是"切过去"。
  const openable = Boolean(path && onOpen);
  // 路径那一行可点：打开所在目录并选中它。**必须真有这张图**才点得动。
  const revealable = Boolean(path && onReveal);
  // 右键复制文件名：同样只在真有这张图时成立（占位文字没有文件名可复制）。
  const copyable = Boolean(path && onCopyName);
  // 「下一张」那格整格可点，但**必须真有下一张**才点得动：固定单图 / NSFW 模式 /
  // 轮播没跑 / 筛完一张不剩时，这格显示的是占位说明，点了也没有下一张可切。

  // 预览框里显示什么：拿不到图时——先说清为什么（后端的原话，或"正在取"），
  // 只有**确实没有这张图**时才显示调用方给的短说明。
  const emptyText = shot.error ?? (path ? "预览生成中…" : placeholder);

  const body = React.createElement(
    "div",
    { className: "wwp-shot" },
    React.createElement(
      "div",
      { className: "wwp-shot-cap" },
      React.createElement("span", { className: "wwp-shot-label" }, label),
      // 状态字样在**左**，倒计时在**右**：读起来是"已暂停 · 34 秒后"，
      // 而倒计时仍然贴着卡片的右边缘（与未暂停时同一个位置，不会跳）。
      pausedTag
        ? React.createElement("span", { className: "wwp-shot-paused" }, pausedTag)
        : null,
      badge ? React.createElement("span", { className: "wwp-shot-badge" }, badge) : null,
    ),
    // ## 缩略图与路径行是两个**各自独立**的点击目标
    //
    // 以前整格只有一个点击含义（图片本身只是顺带跟着走）。用户 2026-10 把这
    // 两处拆成了不同的事：点图是"看这张图"（当前格）、点路径是"这张图在哪儿"。
    // 因此这里不再把 onClick 挂在整格上——挂在整格上，点路径就会连带触发
    // 整格那件事，两件事一起做（或按冒泡顺序只做一件，取决于写法），
    // 都不是用户要的。两处各挂各的，可点范围与看到的完全一致。
    React.createElement(
      "div",
      {
        className: openable ? "wwp-shot-frame wwp-shot-openable" : "wwp-shot-frame",
        ref: frameRef,
        onClick: openable ? () => void onOpen?.() : undefined,
      },
      shot.url
        ? React.createElement("img", {
            className: "wwp-shot-img",
            src: shot.url,
            alt: `${label}的壁纸预览`,
            draggable: false,
            onLoad: (event: React.SyntheticEvent<HTMLImageElement>) => {
              const image = event.currentTarget;
              if (shot.url && image.naturalWidth > 0 && image.naturalHeight > 0) {
                setImageSize({
                  url: shot.url,
                  width: image.naturalWidth,
                  height: image.naturalHeight,
                });
              }
            },
          })
        : React.createElement(
            "span",
            { className: shot.error ? "wwp-shot-empty wwp-bad" : "wwp-shot-empty" },
            emptyText,
          ),
      // 「实际屏幕显示范围」框（1.17.0）：两屏的当前/下一张都画。
      // 只有 Fill 且图片与屏幕比例不同、有移动余量时才能拖/滚轮。
      geometry
        ? React.createElement("div", {
            className: `wwp-shot-range${
              canInteract
                ? dragging
                  ? " wwp-shot-range-movable wwp-shot-range-dragging"
                  : " wwp-shot-range-movable"
                : ""
            }`,
            "data-monitor": monitorName ?? "",
            style: {
              left: `${geometry.range.left}px`,
              top: `${geometry.range.top}px`,
              width: `${geometry.range.width}px`,
              height: `${geometry.range.height}px`,
            },
            onClick: (event: React.MouseEvent) => event.stopPropagation(),
            onPointerDown: onRangePointerDown,
            onPointerMove: onRangePointerMove,
            onPointerUp: finishRangeDrag,
            onPointerCancel: finishRangeDrag,
          })
        : null,
    ),
    React.createElement(
      "span",
      {
        className: revealable
          ? "wwp-shot-path wwp-path-ellipsis wwp-shot-copy"
          : "wwp-shot-path wwp-path-ellipsis wwp-dim",
        // 完整路径挂在悬浮提示里：格子里那一行会被截断。
        title: path ?? "",
        onClick: revealable ? () => void onReveal?.() : undefined,
        // 右键 = 复制文件名（不含扩展名）。**必须调 preventDefault**：
        // WebView2 的默认右键菜单里有"重新加载""另存为"这类项，它盖在这行字上
        // 会让人以为右键点错了地方（这里要的是一次复制，不是菜单）。
        onContextMenu: copyable
          ? (event: React.MouseEvent) => {
              event.preventDefault();
              void onCopyName?.();
            }
          : undefined,
      },
      // ## 这里给的是**完整路径**，不是"最后两级"的缩写
      //
      // `.wwp-path-ellipsis` 的 `direction: rtl` 让省略号出现在**开头**
      // （保留能分辨图片的结尾目录名，见 §7.21）。而自己先在字符串前面拼一个
      // `…\` 会踩到 bidi：开头的省略号是"中性字符"，在 rtl 段落里会被排到
      // **行尾**——实测出来的效果是"竖构图\IMG_2291.jpg…"，正好把省略号放错了边。
      // 交给 CSS 截断就没有这个问题，而且与图库页、回收站页的路径写法一致。
      path ?? placeholder,
    ),
  );

  // 悬浮提示挂在**整格**上：缩略图与路径都想看说明，两处各挂一个会显得零碎。
  return tip
    ? React.createElement(Tooltip, { text: tip, children: body })
    : body;
}

/** 缩略图的结果：成功是 data URL，失败是后端给的那句原因。 */
interface Shot {
  url: string | null;
  error: string | null;
  /** 还在请求中（既没有 url 也没有 error）。 */
  pending: boolean;
}

/**
 * 最多记住几张缩略图（每张 base64 几十 KB）。
 *
 * 播放页一直开着时，每换一张纸就会遇到一个新路径。不设上限的话这个表会随着
 * 时间一直长（几千张就是几十 MB），而上限之内足够覆盖"当前 + 下一张"、
 * 以及来回切页、切列表时的复用。超出时按插入顺序丢掉最早的那张。
 */
const CACHE_LIMIT = 12;

/**
 * 按路径取缩略图。**路径不变就不重复请求**（见组件文档）。
 *
 * 请求回来后写进缓存；若那时组件已经切到别的路径（或卸载了），就只更新缓存、
 * 不再触发重渲染——同一个路径以后再遇到时直接用缓存里的结果。
 */
function useThumbnail(
  path: string | null,
  refreshKey?: number,
): { url: string | null; error: string | null } {
  const cache = React.useRef(new Map<string, Shot>());
  const [, bump] = React.useState(0);

  // 物理裁剪之后同一路径的内容变了、缓存键（前端按路径）失效：
  // refreshKey 变化时清空整张表重新取（缩略图后端的键含 mtime/大小，会生成新图）。
  React.useEffect(() => {
    if (refreshKey === undefined) return;
    cache.current.clear();
    bump((value) => value + 1);
  }, [refreshKey]);

  React.useEffect(() => {
    if (!path || cache.current.has(path)) {
      return;
    }
    let cancelled = false;
    const remember = (shot: Shot) => {
      cache.current.set(path, shot);
      // 超上限就丢最早的那张（Map 按插入顺序迭代）。
      while (cache.current.size > CACHE_LIMIT) {
        const oldest = cache.current.keys().next().value;
        if (oldest === undefined || oldest === path) break;
        cache.current.delete(oldest);
      }
      if (!cancelled) bump((value) => value + 1);
    };

    cache.current.set(path, { url: null, error: null, pending: true });
    bump((value) => value + 1);

    api
      .wallpaperThumbnail(path)
      .then((url) => remember({ url, error: null, pending: false }))
      .catch((cause) => {
        // 后端给的是人话（"文件不存在或不可用"、"这张图太大"…），原样显示。
        const message = String(cause);
        remember({ url: null, error: message, pending: false });
        void api.logDebug(`壁纸缩略图失败（${path}）：${message}`);
      });

    return () => {
      cancelled = true;
      // 还没拿到结果就走了：把"正在取"的占位删掉，免得下次看到它一直转。
      // 已经有结果的不动——那是可复用的缓存。
      if (cache.current.get(path)?.pending) {
        cache.current.delete(path);
      }
    };
  }, [path, refreshKey]);

  if (!path) return { url: null, error: null };
  const hit = cache.current.get(path);
  if (!hit || hit.pending) return { url: null, error: null };
  return { url: hit.url, error: hit.error };
}

