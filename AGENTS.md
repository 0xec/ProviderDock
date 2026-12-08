# Repository Agent Instructions

## macOS WidgetKit Extension Build & Refresh Workflow

Only run the build, embed, install, and registration refresh flow below when the user explicitly asks to rebuild, package, or reinstall the app. Regular development changes (e.g. running in dev mode) do **not** require this flow.

When the user does explicitly request a rebuild/reinstall and the change is related to the macOS WidgetKit extension (`src-tauri/macos-widget/`, `src-tauri/src/widget_sync.rs`, or widget-related settings/sync behavior), run the full flow below so macOS WidgetKit picks up the changes and does not lose or cache the old extension:

1. **Build the Tauri macOS `.app` bundle:**
   ```bash
   bun run tauri build --bundles app
   ```

2. **Build and embed `QuotaWidgetExtension.appex`:**
   ```bash
   bash src-tauri/macos-widget/build_and_embed.sh
   ```
   - Never use `codesign --deep` on the outer `.app` bundle, as it strips `QuotaWidgetExtension.entitlements` (`com.apple.security.app-sandbox`), causing `pluginkit` to silently reject the widget. Always sign inside-out: sign `.appex` with `--entitlements src-tauri/macos-widget/QuotaWidgetExtension/QuotaWidgetExtension.entitlements`, then sign `ProviderDock.app`.

3. **Install to `/Applications/ProviderDock.app`, clean up build-dir registration, and refresh `chronod`:**
   ```bash
   pluginkit -r src-tauri/target/release/bundle/macos/ProviderDock.app/Contents/PlugIns/QuotaWidgetExtension.appex || true
   rm -rf /Applications/ProviderDock.app
   cp -R src-tauri/target/release/bundle/macos/ProviderDock.app /Applications/ProviderDock.app
   /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f /Applications/ProviderDock.app
   pluginkit -a /Applications/ProviderDock.app/Contents/PlugIns/QuotaWidgetExtension.appex
   killall chronod 2>/dev/null || true
   ```

4. **Verify registration & entitlements:**
   ```bash
   pluginkit -m -v -p com.apple.widgetkit-extension | grep -i provider.dock
   codesign -d --entitlements - /Applications/ProviderDock.app/Contents/PlugIns/QuotaWidgetExtension.appex
   ```
   - `pluginkit` output must point to `/Applications/ProviderDock.app/Contents/PlugIns/QuotaWidgetExtension.appex` (not `src-tauri/target/release/...`).
   - Entitlements must include `com.apple.security.app-sandbox = true` and `group.com.agent.provider.dock`.
