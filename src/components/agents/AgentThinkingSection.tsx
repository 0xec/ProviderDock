import { useSnapshot } from "../../store";
import { api, type AgentInfo } from "../../api";
import { ThinkingLevelMapper } from "../ThinkingLevelMapper";

/** 思考档位自动映射编辑区。 */
export function AgentThinkingSection({ agent }: { agent: AgentInfo }) {
  const { run } = useSnapshot();

  return (
    <ThinkingLevelMapper
      direction={agent.thinkingFallbackDirection ?? "up"}
      routeMode={agent.routeMode === "proxy" ? "proxy" : "direct"}
      onDirectionChange={(direction) =>
        run(() => api.setThinkingFallbackDirection(agent.id, direction))
      }
    />
  );
}
