import { Modal, Typography } from "antd";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { UpdateInfo } from "../api";

/** Open the GitHub release page in the system browser; on failure, tell the user the URL. */
export async function openReleasePage(info: UpdateInfo): Promise<void> {
  try {
    await openUrl(info.downloadUrl);
  } catch {
    Modal.error({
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