export const VERSION_CLICKS_REQUIRED = 5;
export const VERSION_CLICK_GAP_MS = 2000;
export const VERSION_REVEAL_MS = 10_000;

export interface VersionClickState {
  count: number;
  lastAt: number | null;
  revealed: boolean;
}

export const initialVersionClickState: VersionClickState = {
  count: 0,
  lastAt: null,
  revealed: false,
};

/**
 * 连续点击版本号。相邻两次间隔不超过 2 秒才累加，超时从 1 重新计。
 * 满 5 次后进入 revealed。显示期间再点保持不变，等界面过 10 秒恢复初始状态后可以再次连点。
 */
export function nextVersionClicks(state: VersionClickState, now: number): VersionClickState {
  if (state.revealed) return state;
  const continuous = state.lastAt !== null && now - state.lastAt <= VERSION_CLICK_GAP_MS;
  const count = continuous ? state.count + 1 : 1;
  return {
    count,
    lastAt: now,
    revealed: count >= VERSION_CLICKS_REQUIRED,
  };
}
