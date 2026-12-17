import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { Alert, Button, theme as antdTheme } from "antd";
import { CloseOutlined, DeleteOutlined, ThunderboltOutlined } from "@ant-design/icons";
import { isDarkMode } from "../theme";
import { useSnapshot } from "../store";
import {
  buildDragPreviewPath,
  buildRibbonPath,
  buildRecommendedMappings,
  type BindingKey,
  type CanonicalReasoningLevel,
  type MappingItem,
  type ModelThinkingSchema,
  type SemanticTone,
  type ThinkingTier,
} from "../utils/thinkingMapping";
import "./ThinkingLevelMapper.css";

export interface ThinkingLevelMapperProps {
  models: ModelThinkingSchema[];
  hiddenNoThinkingCount: number;
  tiers: ThinkingTier[];
  mappings: MappingItem[];
  routeMode: "proxy" | "direct";
  disabled?: boolean;
  onChange: (nextMappings: MappingItem[]) => void;
  onOpenPool?: () => void;
}

type TonePalette = { fill: string; stroke: string };

type SourcePoint = { bindingKey: BindingKey; optionId: CanonicalReasoningLevel };

type DragState = {
  pointerId: number;
  startX: number;
  startY: number;
  x: number;
  y: number;
  source: SourcePoint;
  moved: boolean;
};

type Rect = { left: number; top: number; width: number; height: number };

type NodeLayout = {
  sources: Map<string, Rect>;
  targets: Map<string, Rect>;
};

type RibbonGeometry = {
  key: string;
  mapping: MappingItem;
  sourceKey: string;
  path: string;
  midX: number;
  midY: number;
};

type DragPreview = {
  path: string;
  fill: string;
};

const TONE_PALETTES: Record<SemanticTone, { light: TonePalette; dark: TonePalette }> = {
  off: { light: { fill: "#94A3B8", stroke: "#64748B" }, dark: { fill: "#64748B", stroke: "#94A3B8" } },
  low: { light: { fill: "#38BDF8", stroke: "#0284C7" }, dark: { fill: "#38BDF8", stroke: "#7DD3FC" } },
  medium: { light: { fill: "#818CF8", stroke: "#4F46E5" }, dark: { fill: "#818CF8", stroke: "#A5B4FC" } },
  high: { light: { fill: "#A855F7", stroke: "#7E22CE" }, dark: { fill: "#C084FC", stroke: "#D8B4FE" } },
  max: { light: { fill: "#EC4899", stroke: "#BE185D" }, dark: { fill: "#F472B6", stroke: "#F9A8D4" } },
};

const sourceKeyOf = (bindingKey: string, optionId: string) => `${bindingKey}::${optionId}`;

function sourceLabel(model: Pick<ModelThinkingSchema, "name" | "options">, optionId: CanonicalReasoningLevel) {
  const option = model.options.find((item) => item.id === optionId);
  return `${model.name} · ${option?.label ?? optionId}`;
}

function mappingKey(mapping: Pick<MappingItem, "bindingKey" | "tierId">) {
  return `${mapping.bindingKey}::${mapping.tierId}`;
}

function ribbonKey(mapping: MappingItem) {
  return `${mappingKey(mapping)}::${mapping.optionId}`;
}

/** 将已建立映射按模型、原生档位、目标档位三级稳定排序，减少流带交叉。 */
function orderMappings(mappings: MappingItem[], models: ModelThinkingSchema[], tiers: ThinkingTier[]) {
  const modelOrder = new Map(models.map((model, index) => [model.bindingKey, index]));
  const optionOrder = new Map(
    models.flatMap((model) => model.options.map((option) => [sourceKeyOf(model.bindingKey, option.id), option.weight]))
  );
  const tierOrder = new Map(tiers.map((tier, index) => [tier.id, index]));
  return [...mappings].sort((a, b) => {
    const modelDiff = (modelOrder.get(a.bindingKey) ?? 0) - (modelOrder.get(b.bindingKey) ?? 0);
    if (modelDiff !== 0) return modelDiff;
    const optionDiff =
      (optionOrder.get(sourceKeyOf(a.bindingKey, a.optionId)) ?? 0) -
      (optionOrder.get(sourceKeyOf(b.bindingKey, b.optionId)) ?? 0);
    if (optionDiff !== 0) return optionDiff;
    return (tierOrder.get(a.tierId) ?? 0) - (tierOrder.get(b.tierId) ?? 0);
  });
}

/** 源端槽位在 24px 高度内均分；一对多时按需缩小缝隙，绝不越出锚点。 */
function allocateSlots(count: number, top: number, height: number, gap: number) {
  if (count <= 0) return [];
  const available = Math.max(2, height);
  const safeGap = Math.min(gap, available / (count * 4));
  const each = Math.max(0.5, (available - safeGap * (count - 1)) / count);
  const used = each * count + safeGap * (count - 1);
  return Array.from({ length: count }, (_, index) => ({
    top: top + (available - used) / 2 + index * (each + safeGap),
    height: each,
  }));
}

/** 思考档位映射配置器：支持拖拽、两步点选、键盘连线与悬停断开。 */
export function ThinkingLevelMapper({
  models,
  hiddenNoThinkingCount,
  tiers,
  mappings,
  routeMode,
  disabled = false,
  onChange,
  onOpenPool,
}: ThinkingLevelMapperProps) {
  const { token } = antdTheme.useToken();
  const { settings } = useSnapshot();
  const dark = isDarkMode(settings);
  const filterId = `thinking-drag-glow-${useId().replace(/[^a-zA-Z0-9_-]/g, "")}`;
  const rootRef = useRef<HTMLDivElement>(null);
  const sourceRefs = useRef(new Map<string, HTMLButtonElement>());
  const targetRefs = useRef(new Map<string, HTMLButtonElement>());
  const dragStateRef = useRef<DragState | null>(null);
  const feedbackTimer = useRef<number | undefined>(undefined);
  const suppressSourceClick = useRef(false);
  const [layout, setLayout] = useState<NodeLayout>({ sources: new Map(), targets: new Map() });
  const [selectedSource, setSelectedSource] = useState<SourcePoint | null>(null);
  const [dragState, setDragState] = useState<DragState | null>(null);
  const [hovered, setHovered] = useState<{ source?: SourcePoint; tierId?: string; mapping?: MappingItem }>({});
  const [focusedMapping, setFocusedMapping] = useState<string | null>(null);
  const [feedback, setFeedback] = useState("");
  const [exitingRibbons, setExitingRibbons] = useState<RibbonGeometry[]>([]);
  const [dragPreview, setDragPreview] = useState<DragPreview | null>(null);
  const [dragPreviewVisible, setDragPreviewVisible] = useState(false);
  const previousRibbonsRef = useRef<RibbonGeometry[]>([]);
  const exitTimersRef = useRef(new Map<string, number>());
  const fadeMs = settings.uiAnimations ? 520 : 0;

  // 指针按下即注册全局监听；否则首次 pointermove 发生时监听尚未挂载，
  // moved 永远无法从 false 切换为 true，拖拽会失效。
  const pointerActive = dragState !== null;

  const showFeedback = useCallback((text: string) => {
    setFeedback(text);
    window.clearTimeout(feedbackTimer.current);
    feedbackTimer.current = window.setTimeout(() => setFeedback(""), 2600);
  }, []);

  useEffect(() => () => window.clearTimeout(feedbackTimer.current), []);

  useEffect(
    () => () => {
      for (const timer of exitTimersRef.current.values()) window.clearTimeout(timer);
      exitTimersRef.current.clear();
    },
    [],
  );

  const clearInteraction = useCallback(() => {
    dragStateRef.current = null;
    setDragState(null);
    setSelectedSource(null);
    setHovered({});
  }, []);

  const measureNodes = useCallback(() => {
    const root = rootRef.current;
    if (!root) return;
    // SVG 只占据中间 bridge 列；所有坐标必须相对 bridge 计算，
    // 不能相对三列 canvas，否则流带会整体右移一个 bridge 宽度。
    const bridge = root.querySelector<HTMLElement>(".thinking-level-mapper__bridge");
    if (!bridge) return;
    const bridgeBox = bridge.getBoundingClientRect();
    const sources = new Map<string, Rect>();
    const targets = new Map<string, Rect>();
    sourceRefs.current.forEach((element, key) => {
      const anchor = element.querySelector<HTMLElement>(".thinking-level-mapper__anchor") ?? element;
      const box = anchor.getBoundingClientRect();
      sources.set(key, {
        left: box.right - bridgeBox.left,
        top: box.top - bridgeBox.top,
        width: box.width,
        height: box.height,
      });
    });
    targetRefs.current.forEach((element, key) => {
      const box = element.getBoundingClientRect();
      targets.set(key, {
        left: box.left - bridgeBox.left,
        top: box.top - bridgeBox.top,
        width: box.width,
        height: box.height,
      });
    });
    setLayout({ sources, targets });
  }, []);

  const layoutSignature = `${models.map((model) => `${model.bindingKey}:${model.options.map((option) => option.id).join(",")}`).join("|")}::${tiers.map((tier) => tier.id).join("|")}`;

  useEffect(() => {
    const root = rootRef.current;
    if (!root) return;
    let frame = 0;
    const schedule = () => {
      window.cancelAnimationFrame(frame);
      frame = window.requestAnimationFrame(measureNodes);
    };
    const observer = new ResizeObserver(schedule);
    observer.observe(root);
    root.querySelectorAll<HTMLElement>("[data-thinking-measure]").forEach((element) => observer.observe(element));
    window.addEventListener("resize", schedule);
    measureNodes();
    return () => {
      window.cancelAnimationFrame(frame);
      observer.disconnect();
      window.removeEventListener("resize", schedule);
    };
  }, [layoutSignature, measureNodes]);

  useEffect(() => {
    clearInteraction();
  }, [clearInteraction, layoutSignature]);

  const validMappings = useMemo(() => {
    const validSources = new Set(models.flatMap((model) => model.options.map((option) => sourceKeyOf(model.bindingKey, option.id))));
    const validTiers = new Set(tiers.map((tier) => tier.id));
    return orderMappings(
      mappings.filter((mapping) => validSources.has(sourceKeyOf(mapping.bindingKey, mapping.optionId)) && validTiers.has(mapping.tierId)),
      models,
      tiers
    );
  }, [mappings, models, tiers]);

  const modelByKey = useMemo(() => new Map(models.map((model) => [model.bindingKey, model])), [models]);
  const tierByKey = useMemo(() => new Map(tiers.map((tier) => [tier.id, tier])), [tiers]);

  const getTone = useCallback(
    (tone: SemanticTone): TonePalette => {
      const palette = TONE_PALETTES[tone] ?? TONE_PALETTES.medium;
      return dark ? palette.dark : palette.light;
    },
    [dark]
  );

  const sourceTone = useCallback(
    (source: SourcePoint) => {
      const option = modelByKey.get(source.bindingKey)?.options.find((item) => item.id === source.optionId);
      return getTone(option?.tone ?? "medium");
    },
    [getTone, modelByKey]
  );

  // 流带颜色跟随右侧 Harness 档位，与其卡片左侧色条完全一致。
  const targetTone = useCallback(
    (tierId: string) => getTone(tierByKey.get(tierId)?.tone ?? "medium"),
    [getTone, tierByKey]
  );

  const commitMapping = useCallback(
    (source: SourcePoint, tierId: string) => {
      if (disabled || !tiers.some((tier) => tier.id === tierId)) return;
      const sourceModel = modelByKey.get(source.bindingKey);
      if (!sourceModel?.options.some((option) => option.id === source.optionId)) return;
      const existing = validMappings.find((mapping) => mappingKey(mapping) === mappingKey({ bindingKey: source.bindingKey, tierId }));
      const nextItem: MappingItem = { bindingKey: source.bindingKey, optionId: source.optionId, tierId };
      if (existing?.optionId === source.optionId) {
        showFeedback("该映射已存在");
        clearInteraction();
        return;
      }
      onChange([
        ...validMappings.filter((mapping) => mappingKey(mapping) !== mappingKey(nextItem)),
        nextItem,
      ]);
      showFeedback(existing ? "已替换原映射" : "已建立映射");
      clearInteraction();
    },
    [clearInteraction, disabled, modelByKey, onChange, showFeedback, tiers, validMappings]
  );

  const layoutTargetsRef = useRef(layout.targets);
  layoutTargetsRef.current = layout.targets;
  const commitMappingRef = useRef(commitMapping);
  commitMappingRef.current = commitMapping;

  const removeMapping = useCallback(
    (mapping: MappingItem) => {
      if (disabled) return;
      onChange(validMappings.filter((item) => mappingKey(item) !== mappingKey(mapping)));
      showFeedback("已断开映射");
    },
    [disabled, onChange, showFeedback, validMappings]
  );

  const beginDrag = (event: ReactPointerEvent<HTMLButtonElement>, source: SourcePoint) => {
    if (disabled || event.button !== 0) return;
    event.currentTarget.setPointerCapture?.(event.pointerId);
    const initial: DragState = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      x: event.clientX,
      y: event.clientY,
      source,
      moved: false,
    };
    dragStateRef.current = initial;
    setDragState(initial);
    setFeedback("拖到右侧档位，或直接点击右侧档位建立关联");
  };

  const activateSource = (source: SourcePoint) => {
    if (disabled) return;
    if (selectedSource?.bindingKey === source.bindingKey && selectedSource.optionId === source.optionId) {
      clearInteraction();
      return;
    }
    setSelectedSource(source);
    showFeedback("请选择右侧档位，按 Esc 取消");
  };

  const activateTarget = (tierId: string) => {
    if (disabled) return;
    if (selectedSource) commitMapping(selectedSource, tierId);
  };

  useLayoutEffect(() => {
    if (!pointerActive) return;
    document.body.style.cursor = "grabbing";
    const hitTarget = (clientX: number, clientY: number): string | null => {
      const bridge = rootRef.current?.querySelector(".thinking-level-mapper__bridge")?.getBoundingClientRect();
      if (!bridge) return null;
      for (const [tierId, rect] of layoutTargetsRef.current) {
        if (
          clientX >= bridge.left + rect.left - 8 &&
          clientX <= bridge.left + rect.left + rect.width + 8 &&
          clientY >= bridge.top + rect.top &&
          clientY <= bridge.top + rect.top + rect.height
        ) {
          return tierId;
        }
      }
      return null;
    };

    const onMove = (event: PointerEvent) => {
      const current = dragStateRef.current;
      if (!current || current.pointerId !== event.pointerId) return;
      event.preventDefault();
      const moved = current.moved || Math.hypot(event.clientX - current.startX, event.clientY - current.startY) > 4;
      const next = { ...current, x: event.clientX, y: event.clientY, moved };
      dragStateRef.current = next;
      setDragState(next);
      if (moved && !current.moved) setSelectedSource(next.source);
      if (moved) setHovered({ source: next.source, tierId: hitTarget(event.clientX, event.clientY) ?? undefined });
    };

    const finish = (event: PointerEvent, cancelled: boolean) => {
      const current = dragStateRef.current;
      if (!current || current.pointerId !== event.pointerId) return;
      if (!cancelled && current.moved) {
        suppressSourceClick.current = true;
        window.setTimeout(() => { suppressSourceClick.current = false; }, 0);
        const tierId = hitTarget(event.clientX, event.clientY);
        if (tierId) commitMappingRef.current(current.source, tierId);
        else showFeedback("未放到档位上，映射未更改");
      }
      clearInteraction();
    };

    const onUp = (event: PointerEvent) => finish(event, false);
    const onCancel = (event: PointerEvent) => finish(event, true);
    const onBlur = () => clearInteraction();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") clearInteraction();
    };
    window.addEventListener("pointermove", onMove, { passive: false });
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
    window.addEventListener("blur", onBlur);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      document.body.style.cursor = "";
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      window.removeEventListener("blur", onBlur);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [clearInteraction, pointerActive, showFeedback]);

  useEffect(() => {
    if (!selectedSource) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") clearInteraction();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [clearInteraction, selectedSource]);

  const handleSourceClick = (source: SourcePoint) => {
    if (suppressSourceClick.current) {
      suppressSourceClick.current = false;
      return;
    }
    activateSource(source);
  };

  const handleSourceKeyDown = (event: ReactKeyboardEvent<HTMLButtonElement>, source: SourcePoint) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      activateSource(source);
    } else if (event.key === "Escape") {
      clearInteraction();
    }
  };

  const handleTargetKeyDown = (event: ReactKeyboardEvent<HTMLButtonElement>, tierId: string) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      activateTarget(tierId);
    } else if (event.key === "Escape") {
      clearInteraction();
    }
  };

  const bridgeBox = rootRef.current?.querySelector(".thinking-level-mapper__bridge")?.getBoundingClientRect();
  const bridgeSize = bridgeBox
    ? { width: bridgeBox.width, height: bridgeBox.height }
    : { width: 0, height: 0 };

  const ribbons = useMemo(() => {
    const bySource = new Map<string, MappingItem[]>();
    const byTarget = new Map<string, MappingItem[]>();
    for (const mapping of validMappings) {
      const sourceKey = sourceKeyOf(mapping.bindingKey, mapping.optionId);
      bySource.set(sourceKey, [...(bySource.get(sourceKey) ?? []), mapping]);
      byTarget.set(mapping.tierId, [...(byTarget.get(mapping.tierId) ?? []), mapping]);
    }
    const geometry: RibbonGeometry[] = [];
    for (const [sourceKey, sourceMappings] of bySource) {
      const sourceRect = layout.sources.get(sourceKey);
      if (!sourceRect) continue;
      const sourceSlotHeight = Math.min(24, sourceRect.height);
      const sourceSlots = allocateSlots(
        sourceMappings.length,
        sourceRect.top + (sourceRect.height - sourceSlotHeight) / 2,
        sourceSlotHeight,
        1.5
      );
      sourceMappings.forEach((mapping, index) => {
        const targetRect = layout.targets.get(mapping.tierId);
        if (!targetRect) return;
        const targetMappings = byTarget.get(mapping.tierId) ?? [];
        const targetSlots = allocateSlots(
          targetMappings.length,
          targetRect.top + 10,
          Math.max(24, targetRect.height - 20),
          targetMappings.length <= 6 ? 3 : 1.5
        );
        const targetIndex = targetMappings.indexOf(mapping);
        const sourceSlot = sourceSlots[index];
        const targetSlot = targetSlots[targetIndex];
        if (!sourceSlot || !targetSlot) return;
        geometry.push({
          key: ribbonKey(mapping),
          mapping,
          sourceKey,
          path: buildRibbonPath(
            sourceRect.left,
            sourceSlot.top,
            sourceSlot.top + sourceSlot.height,
            targetRect.left,
            targetSlot.top,
            targetSlot.top + targetSlot.height
          ),
          midX: (sourceRect.left + targetRect.left) / 2,
          midY: (sourceSlot.top + sourceSlot.height / 2 + targetSlot.top + targetSlot.height / 2) / 2,
        });
      });
    }
    return geometry;
  }, [layout, validMappings]);

  // 保留正在退出的流带，直到透明度过渡完成后再卸载。
  useEffect(() => {
    const previous = previousRibbonsRef.current;
    const currentKeys = new Set(ribbons.map((ribbon) => ribbon.key));
    const previousKeys = new Set(previous.map((ribbon) => ribbon.key));
    const removed = previous.filter((ribbon) => !currentKeys.has(ribbon.key));
    const added = ribbons.filter((ribbon) => !previousKeys.has(ribbon.key));

    for (const ribbon of added) {
      const timer = exitTimersRef.current.get(ribbon.key);
      if (timer !== undefined) {
        window.clearTimeout(timer);
        exitTimersRef.current.delete(ribbon.key);
      }
    }

    setExitingRibbons((current) => [
      ...current.filter((ribbon) => !currentKeys.has(ribbon.key)),
      ...removed.filter((ribbon) => !current.some((item) => item.key === ribbon.key)),
    ]);

    for (const ribbon of removed) {
      const timer = window.setTimeout(() => {
        setExitingRibbons((current) => current.filter((item) => item.key !== ribbon.key));
        exitTimersRef.current.delete(ribbon.key);
      }, fadeMs);
      exitTimersRef.current.set(ribbon.key, timer);
    }

    previousRibbonsRef.current = ribbons;
  }, [fadeMs, ribbons]);

  const currentRibbonKeys = useMemo(() => new Set(ribbons.map((ribbon) => ribbon.key)), [ribbons]);
  const visibleRibbons = useMemo(
    () => [...exitingRibbons.filter((ribbon) => !currentRibbonKeys.has(ribbon.key)), ...ribbons],
    [currentRibbonKeys, exitingRibbons, ribbons],
  );

  const dragPoint = useMemo(() => {
    if (!dragState?.moved || !bridgeBox) return null;
    const sourceRect = layout.sources.get(sourceKeyOf(dragState.source.bindingKey, dragState.source.optionId));
    const sourceX = sourceRect?.left ?? 0;
    const sourceY = sourceRect ? sourceRect.top + sourceRect.height / 2 : bridgeBox.height / 2;
    const pointerX = dragState.x - bridgeBox.left;
    const pointerY = dragState.y - bridgeBox.top;
    const targetId = hovered.tierId;
    const targetRect = targetId ? layout.targets.get(targetId) : undefined;
    const endX = targetRect?.left ?? pointerX;
    const endY = targetRect ? targetRect.top + targetRect.height / 2 : pointerY;
    return {
      x1: sourceX,
      y1: sourceY,
      x2: endX,
      y2: endY,
      path: buildDragPreviewPath(sourceX, sourceY, endX, endY),
    };
  }, [bridgeBox, dragState, hovered.tierId, layout]);

  const dragPreviewPath = dragPoint?.path ?? null;
  const dragPreviewFill =
    dragPoint && dragState
      ? hovered.tierId
        ? targetTone(hovered.tierId).fill
        : sourceTone(dragState.source).fill
      : null;
  useEffect(() => {
    if (dragPreviewPath && dragPreviewFill) {
      setDragPreview({ path: dragPreviewPath, fill: dragPreviewFill });
      setDragPreviewVisible(true);
      return;
    }
    setDragPreviewVisible(false);
    const timer = window.setTimeout(() => setDragPreview(null), fadeMs);
    return () => window.clearTimeout(timer);
  }, [dragPreviewFill, dragPreviewPath, fadeMs, hovered.tierId, sourceTone, targetTone]);

  const activeSourceKey = selectedSource ? sourceKeyOf(selectedSource.bindingKey, selectedSource.optionId) : null;
  const hoveredMappingKey = hovered.mapping ? mappingKey(hovered.mapping) : null;
  const selectedTierId = dragState?.moved ? hovered.tierId : undefined;
  const isEmpty = validMappings.length === 0 && !dragState?.moved;

  const rootStyle = {
    "--tlm-bg": token.colorBgContainer,
    "--tlm-bg-elevated": token.colorBgElevated,
    "--tlm-text": token.colorText,
    "--tlm-text-secondary": token.colorTextSecondary,
    "--tlm-border": token.colorBorderSecondary,
    "--tlm-primary": token.colorPrimary,
    "--tlm-primary-bg": token.colorPrimaryBg,
    "--tlm-primary-border": token.colorPrimaryBorder,
    "--tlm-fill-secondary": token.colorFillSecondary,
    "--tlm-danger": token.colorError,
    "--tlm-motion": settings.uiAnimations ? "140ms" : "0ms",
    "--tlm-ribbon-enter-duration": settings.uiAnimations ? "520ms" : "0ms",
    "--tlm-ribbon-exit-duration": settings.uiAnimations ? "520ms" : "0ms",
  } as CSSProperties;

  return (
    <section
      ref={rootRef}
      className="thinking-level-mapper"
      style={rootStyle}
      aria-label="思考档位映射"
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
          setFocusedMapping(null);
          if (selectedSource) clearInteraction();
        }
      }}
    >
      <div className="thinking-level-mapper__header">
        <div className="thinking-level-mapper__heading">
          <strong>思考档位映射</strong>
          <span className="thinking-level-mapper__subtitle">
            将左侧模型的原生思考配置拖拽或点选关联到右侧 Harness 档位，悬停流带可点击 × 断开
          </span>
        </div>
        <div className="thinking-level-mapper__actions">
          <Button
            size="small"
            icon={<ThunderboltOutlined />}
            disabled={disabled || models.length === 0 || tiers.length === 0}
            onClick={() => {
              onChange(buildRecommendedMappings(models, tiers));
              showFeedback("已应用智能推荐");
              clearInteraction();
            }}
          >
            智能推荐
          </Button>
          <Button
            size="small"
            icon={<DeleteOutlined />}
            disabled={disabled || validMappings.length === 0}
            onClick={() => {
              onChange([]);
              showFeedback("已清空全部映射");
              clearInteraction();
            }}
          >
            清空
          </Button>
        </div>
      </div>

      {routeMode !== "proxy" && (
        <Alert
          type="info"
          showIcon
          message="当前为「直写配置」模式，请求不经本地网关，映射配置仅在切换为「本地路由」后生效（当前仍可编辑并保存）"
        />
      )}

      <div className="thinking-level-mapper__canvas">
        <div className="thinking-level-mapper__column" data-thinking-measure>
          <span className="thinking-level-mapper__column-title">已启用模型</span>
          {models.map((model) => (
            <div className="thinking-level-mapper__model" key={model.bindingKey}>
              <span className="thinking-level-mapper__model-title" title={`${model.name}（${model.modelId}）`}>
                {model.name}
              </span>
              {model.showSubBadge && (
                <span className="thinking-level-mapper__model-sub" title={`来源订阅：${model.subName}`}>
                  {model.subName}
                </span>
              )}
              <div className="thinking-level-mapper__source-list">
                {model.options.map((option) => {
                  const source = { bindingKey: model.bindingKey, optionId: option.id };
                  const sourceKey = sourceKeyOf(model.bindingKey, option.id);
                  const selected = activeSourceKey === sourceKey;
                  const linkedCount = validMappings.filter((mapping) => sourceKeyOf(mapping.bindingKey, mapping.optionId) === sourceKey).length;
                  const palette = getTone(option.tone);
                  const toneStyle = { "--tone-fill": palette.fill, "--tone-stroke": palette.stroke } as CSSProperties;
                  return (
                    <button
                      type="button"
                      key={option.id}
                      ref={(element) => {
                        if (element) sourceRefs.current.set(sourceKey, element);
                        else sourceRefs.current.delete(sourceKey);
                      }}
                      className="thinking-level-mapper__source"
                      style={toneStyle}
                      disabled={disabled}
                      data-selected={selected}
                      data-disabled={disabled}
                      aria-pressed={selected}
                      aria-label={`${sourceLabel(model, option.id)}，选择后关联到右侧档位`}
                      title={`${model.name} · ${option.label}（已关联 ${linkedCount} 个档位）`}
                      onPointerDown={(event) => beginDrag(event, source)}
                      onClick={() => handleSourceClick(source)}
                      onKeyDown={(event) => handleSourceKeyDown(event, source)}
                      onPointerEnter={() => setHovered({ source })}
                      onPointerLeave={() => setHovered({})}
                    >
                      <span className="thinking-level-mapper__source-dot" />
                      <span className="thinking-level-mapper__source-label">{option.label}</span>
                      {linkedCount > 0 && <span className="thinking-level-mapper__source-count">{linkedCount}</span>}
                      <span className="thinking-level-mapper__anchor" />
                    </button>
                  );
                })}
              </div>
            </div>
          ))}
          {models.length === 0 && <span className="thinking-level-mapper__model-sub">暂无具备思考能力的模型</span>}
        </div>

        <div className="thinking-level-mapper__bridge" data-thinking-measure>
          <svg className="thinking-level-mapper__svg" width={bridgeSize.width} height={bridgeSize.height} aria-hidden="true">
            <defs>
              <filter id={filterId} x="-40%" y="-40%" width="180%" height="180%">
                <feGaussianBlur stdDeviation="3" result="blur" />
                <feMerge>
                  <feMergeNode in="blur" />
                  <feMergeNode in="SourceGraphic" />
                </feMerge>
              </filter>
            </defs>
            {visibleRibbons.map((ribbon, index) => {
              const key = ribbon.key;
              const mappingId = mappingKey(ribbon.mapping);
              const exiting = !currentRibbonKeys.has(key);
              const palette = targetTone(ribbon.mapping.tierId);
              const related =
                !hovered.source && !hovered.tierId && !hovered.mapping
                  ? true
                  : hovered.mapping
                    ? hoveredMappingKey === mappingId
                    : hovered.source
                      ? hovered.source.bindingKey === ribbon.mapping.bindingKey && hovered.source.optionId === ribbon.mapping.optionId
                      : hovered.tierId === ribbon.mapping.tierId;
              const mappingHovered = hoveredMappingKey === mappingId || focusedMapping === mappingId;
              const sourceDimmed = !!hovered.source && (hovered.source.bindingKey !== ribbon.mapping.bindingKey || hovered.source.optionId !== ribbon.mapping.optionId);
              const targetDimmed = !!hovered.tierId && hovered.tierId !== ribbon.mapping.tierId;
              const opacity = dragState?.moved ? 0.14 : mappingHovered ? 0.85 : !related || sourceDimmed || targetDimmed ? 0.06 : dark ? 0.34 : 0.28;
              return (
                <path
                  key={key}
                  className={`thinking-level-mapper__ribbon${exiting ? " is-exiting" : ""}`}
                  d={ribbon.path}
                  fill={palette.fill}
                  style={{
                    fillOpacity: opacity,
                    mixBlendMode: mappingHovered ? "normal" : dark ? "screen" : "multiply",
                    animationDelay: exiting ? undefined : `${Math.min(index, 8) * 35}ms`,
                    pointerEvents: exiting ? "none" : undefined,
                  }}
                  stroke={mappingHovered ? palette.stroke : "none"}
                  strokeWidth={mappingHovered ? 1.2 : 0}
                />
              );
            })}
            {dragPreview && (
              <path
                className="thinking-level-mapper__drag-preview"
                d={dragPreview.path}
                fill={dragPreview.fill}
                fillOpacity={dragPreviewVisible ? (hovered.tierId ? 0.7 : 0.48) : 0}
                filter={`url(#${filterId})`}
              />
            )}
          </svg>

          {/* 单一交互层：避免多个全尺寸 SVG 互相抢夺 pointer 事件导致悬停闪烁。 */}
          <svg
            width={bridgeSize.width}
            height={bridgeSize.height}
            style={{ position: "absolute", inset: 0, overflow: "visible" }}
          >
            {ribbons.map((ribbon) => {
              const key = mappingKey(ribbon.mapping);
              const active = hoveredMappingKey === key || focusedMapping === key;
              const model = modelByKey.get(ribbon.mapping.bindingKey);
              const tier = tierByKey.get(ribbon.mapping.tierId);
              const label = `${model ? sourceLabel(model, ribbon.mapping.optionId) : ribbon.mapping.bindingKey} → ${tier?.label ?? ribbon.mapping.tierId}，按 Enter 断开`;
              return (
                <g
                  key={`hit-${key}`}
                  className="thinking-level-mapper__ribbon-group"
                  role="button"
                  tabIndex={disabled ? -1 : 0}
                  aria-label={label}
                  style={{ pointerEvents: "auto", cursor: "pointer", outline: "none" }}
                  onPointerEnter={() => setHovered({ mapping: ribbon.mapping })}
                  onPointerLeave={() => setHovered({})}
                  onFocus={() => setFocusedMapping(key)}
                  onBlur={() => setFocusedMapping(null)}
                  onClick={(event) => {
                    event.stopPropagation();
                    removeMapping(ribbon.mapping);
                  }}
                  onKeyDown={(event) => {
                    if (event.key === "Enter" || event.key === " ") {
                      event.preventDefault();
                      removeMapping(ribbon.mapping);
                    }
                  }}
                >
                  <path className="thinking-level-mapper__ribbon-hit" d={ribbon.path} />
                  <g
                    className="thinking-level-mapper__remove"
                    transform={`translate(${ribbon.midX}, ${ribbon.midY})`}
                    opacity={active ? 1 : 0}
                    style={{ pointerEvents: active ? "auto" : "none", transition: "opacity 420ms cubic-bezier(0.22, 1, 0.36, 1)" }}
                  >
                    <circle r={10} fill={token.colorBgElevated} stroke={token.colorBorder} />
                    <path d="M -3 -3 L 3 3 M 3 -3 L -3 3" stroke={token.colorText} strokeWidth={1.5} strokeLinecap="round" />
                  </g>
                </g>
              );
            })}
          </svg>

          {isEmpty && (
            <div className="thinking-level-mapper__empty">
              <div className="thinking-level-mapper__empty-inner">
                <span>{models.length === 0 ? "没有可映射的模型" : "从左侧拖拽或点选一个原生档位"}</span>
                {models.length === 0 && onOpenPool && <Button size="small" onClick={onOpenPool}>前往订阅池</Button>}
              </div>
            </div>
          )}
        </div>

        <div className="thinking-level-mapper__column" data-thinking-measure>
          <span className="thinking-level-mapper__column-title">Harness 档位</span>
          <div className="thinking-level-mapper__target-list">
            {tiers.map((tier) => {
              const coveredCount = new Set(validMappings.filter((mapping) => mapping.tierId === tier.id).map((mapping) => mapping.bindingKey)).size;
              const palette = getTone(tier.tone);
              const toneStyle = { "--tone-fill": palette.fill, "--tone-stroke": palette.stroke } as CSSProperties;
              return (
                <button
                  type="button"
                  key={tier.id}
                  ref={(element) => {
                    if (element) targetRefs.current.set(tier.id, element);
                    else targetRefs.current.delete(tier.id);
                  }}
                  className="thinking-level-mapper__target"
                  style={toneStyle}
                  disabled={disabled}
                  data-active={selectedTierId === tier.id || (!!selectedSource && !dragState?.moved)}
                  data-covered={models.length > 0 && coveredCount === models.length}
                  data-disabled={disabled}
                  aria-label={`${tier.label}：${tier.desc}，已覆盖 ${coveredCount} / ${models.length} 模型`}
                  onClick={() => activateTarget(tier.id)}
                  onKeyDown={(event) => handleTargetKeyDown(event, tier.id)}
                  onPointerEnter={() => setHovered((current) => ({ ...current, tierId: tier.id }))}
                  onPointerLeave={() => setHovered((current) => ({ ...current, tierId: undefined }))}
                >
                  <span className="thinking-level-mapper__target-heading">
                    <span className="thinking-level-mapper__target-dot" />
                    <span className="thinking-level-mapper__target-label">{tier.label}</span>
                  </span>
                  <span className="thinking-level-mapper__target-desc">{tier.desc}</span>
                  <span className="thinking-level-mapper__target-coverage">{coveredCount} / {models.length} 模型</span>
                  {selectedTierId === tier.id && <span className="thinking-level-mapper__target-hint">释放关联</span>}
                </button>
              );
            })}
          </div>
        </div>
      </div>

      <div className="thinking-level-mapper__spacer" />

      {selectedSource && !dragState?.moved && (
        <div className="thinking-level-mapper__selection" role="status">
          <span className="thinking-level-mapper__selection-text">
            已选择「{sourceLabel(modelByKey.get(selectedSource.bindingKey) ?? { name: selectedSource.bindingKey, options: [] }, selectedSource.optionId)}」，点击右侧档位建立关联，按 Esc 取消
          </span>
          <Button type="text" size="small" icon={<CloseOutlined />} aria-label="取消选择" onClick={clearInteraction} />
        </div>
      )}

      <div className="thinking-level-mapper__notice">
        <span className="thinking-level-mapper__notice-text">
          未映射档位保持透传；同一档位仅保留一条映射，同一原生配置可关联多个档位。
          {hiddenNoThinkingCount > 0 && (
            <>
              {" "}已隐藏 {hiddenNoThinkingCount} 个未开启思考能力的模型。
              {onOpenPool && <Button type="link" size="small" onClick={onOpenPool}>前往订阅池</Button>}
            </>
          )}
        </span>
        <span className="thinking-level-mapper__feedback" role="status" aria-live="polite">{feedback}</span>
      </div>
    </section>
  );
}
