import { Modal, Typography } from "antd";
import type { HookAPI } from "antd/es/modal/useModal";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { UpdateInfo } from "../api";
import i18n from "../i18n";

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
      title: i18n.t("release.invalidLinkTitle"),
      content: i18n.t("release.invalidLinkContent"),
    });
    return;
  }
  try {
    await openUrl(info.downloadUrl);
  } catch {
    const notify = modal?.error ?? Modal.error;
    notify({
      title: i18n.t("release.cannotOpenBrowserTitle"),
      width: 560,
      content: (
        <span>
          {i18n.t("release.manualCopyHint")}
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