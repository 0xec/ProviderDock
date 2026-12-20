import { Modal, Typography } from "antd";
import type { HookAPI } from "antd/es/modal/useModal";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { UpdateInfo } from "../api";

const ALLOWED_RELEASE_ORIGIN = "https://github.com";
const ALLOWED_RELEASE_PATH = "/0xec/ProviderDock/releases/";

function isAllowedReleaseUrl(url: string): boolean {
  if (typeof url !== "string" || !url) return false;
  try {
    const parsed = new URL(url);
    return (
      parsed.origin === ALLOWED_RELEASE_ORIGIN &&
      parsed.username === "" &&
      parsed.password === "" &&
      parsed.pathname.startsWith(ALLOWED_RELEASE_PATH) &&
      !url.includes("..")
    );
  } catch {
    return false;
  }
}

/** Open the GitHub release page in the system browser; on failure, tell the user the URL. */
export async function openReleasePage(
  info: UpdateInfo,
  modal?: Pick<HookAPI, "error">
): Promise<void> {
  if (!isAllowedReleaseUrl(info.downloadUrl)) {
    const notify = modal?.error ?? Modal.error;
    notify({
      title: "无效的下载链接",
      content: "下载链接不在受信任的 GitHub Releases 地址范围内。",
    });
    return;
  }
  try {
    await openUrl(info.downloadUrl);
  } catch {
    const notify = modal?.error ?? Modal.error;
    notify({
      title: "无法打开浏览器",
      width: 560,
      content: (
        <span>
          请手动复制以下地址，在浏览器中访问以下载新版本：
          <br />
          <Typography.Text
            code
            copyable
            style={{ fontSize: 12, wordBreak: "break-word", overflowWrap: "anywhere" }}
          >
            {info.downloadUrl}
          </Typography.Text>
        </span>
      ),
    });
  }
}