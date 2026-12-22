import Foundation
import CryptoKit
import Security
import WidgetKit

public final class SharedStore: @unchecked Sendable {
    public static let shared = SharedStore()
    public static let appGroupID = "group.com.agent.provider.dock"

    private let accountsKey = "quota_widget_accounts_v1"
    private let snapshotsKey = "quota_widget_snapshots_v1"
    private let providerDockStateKey = "providerdock_widget_state_v1"
    private let refreshIntervalKey = "quota_widget_refresh_interval_v1"
    private let tokensDataKey = "quota_widget_tokens_enc_v1"
    private let masterKeyDefaultsKey = "quota_widget_vault_key_v1"

    private let lock = NSLock()
    private let defaults: UserDefaults? = UserDefaults(suiteName: SharedStore.appGroupID)
    private let keychainService = "com.agent.provider.dock.widget-vault"
    private let keychainAccount = "master-key-v1"

    private init() {}

    // MARK: - Accounts

    public func loadAccounts() -> [AccountConfig] {
        lock.lock()
        defer { lock.unlock() }
        guard let data = defaults?.data(forKey: accountsKey) else { return [] }
        return (try? JSONDecoder().decode([AccountConfig].self, from: data)) ?? []
    }

    public func saveAccounts(_ accounts: [AccountConfig]) {
        lock.lock()
        if let defaults, let data = try? JSONEncoder().encode(accounts) {
            defaults.set(data, forKey: accountsKey)
        }
        lock.unlock()
        WidgetCenter.shared.reloadAllTimelines()
    }

    // MARK: - Snapshots

    public func loadSnapshots() -> [UUID: QuotaSnapshot] {
        lock.lock()
        defer { lock.unlock() }
        guard let data = defaults?.data(forKey: snapshotsKey) else { return [:] }
        return (try? JSONDecoder().decode([UUID: QuotaSnapshot].self, from: data)) ?? [:]
    }

    public func saveSnapshots(_ snapshots: [UUID: QuotaSnapshot]) {
        lock.lock()
        if let defaults, let data = try? JSONEncoder().encode(snapshots) {
            defaults.set(data, forKey: snapshotsKey)
        }
        lock.unlock()
        WidgetCenter.shared.reloadAllTimelines()
    }

    public func mergeSnapshots(_ updates: [UUID: QuotaSnapshot], reloadTimelines: Bool = true) {
        guard !updates.isEmpty else { return }
        lock.lock()
        if let defaults {
            var all: [UUID: QuotaSnapshot]
            if let data = defaults.data(forKey: snapshotsKey),
               let decoded = try? JSONDecoder().decode([UUID: QuotaSnapshot].self, from: data) {
                all = decoded
            } else {
                all = [:]
            }
            for (k, v) in updates {
                all[k] = v
            }
            if let data = try? JSONEncoder().encode(all) {
                defaults.set(data, forKey: snapshotsKey)
            }
        }
        lock.unlock()
        if reloadTimelines {
            WidgetCenter.shared.reloadAllTimelines()
        }
    }

    public func saveSnapshot(_ snapshot: QuotaSnapshot) {
        mergeSnapshots([snapshot.accountId: snapshot])
    }

    // MARK: - Refresh Interval

    public var refreshIntervalMinutes: Int {
        get {
            lock.lock()
            defer { lock.unlock() }
            let val = defaults?.integer(forKey: refreshIntervalKey) ?? 0
            return val > 0 ? val : 15
        }
        set {
            lock.lock()
            defaults?.set(max(1, newValue), forKey: refreshIntervalKey)
            lock.unlock()
            WidgetCenter.shared.reloadAllTimelines()
        }
    }

    // MARK: - Encrypted Token Storage (Keychain Master Key + Shared App Group Vault)

    private enum KeychainLookupResult {
        case found(Data)
        case notFound
        case unavailable
    }

    private func loadKeychainKey() -> KeychainLookupResult {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: keychainAccount,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound {
            return .notFound
        }
        guard status == errSecSuccess, let data = result as? Data, data.count == 32 else {
            return .unavailable
        }
        return .found(data)
    }

    private func saveKeychainKey(_ keyData: Data) -> Bool {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: keychainAccount,
        ]
        let attributes: [String: Any] = [
            kSecValueData as String: keyData,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlock,
        ]
        let status = SecItemUpdate(query as CFDictionary, attributes as CFDictionary)
        if status == errSecSuccess {
            return true
        }
        if status == errSecItemNotFound {
            var addQuery = query
            addQuery.merge(attributes) { _, new in new }
            return SecItemAdd(addQuery as CFDictionary, nil) == errSecSuccess
        }
        return false
    }

    private func getSymmetricKey(allowCreate: Bool) -> SymmetricKey? {
        switch loadKeychainKey() {
        case .found(let keyData):
            return SymmetricKey(data: keyData)
        case .unavailable:
            // Never regenerate or overwrite an existing Keychain key on transient errors.
            return nil
        case .notFound:
            break
        }
        if let defaults,
           let b64 = defaults.string(forKey: masterKeyDefaultsKey),
           let keyData = Data(base64Encoded: b64),
           keyData.count == 32 {
            if saveKeychainKey(keyData) {
                defaults.removeObject(forKey: masterKeyDefaultsKey)
            }
            return SymmetricKey(data: keyData)
        }
        guard allowCreate else {
            return nil
        }
        let key = SymmetricKey(size: .bits256)
        let keyData = key.withUnsafeBytes { Data($0) }
        guard saveKeychainKey(keyData) else {
            return nil
        }
        return key
    }

    private func loadTokenMap() -> [String: String] {
        guard let defaults,
              let sealedData = defaults.data(forKey: tokensDataKey),
              let key = getSymmetricKey(allowCreate: false) else {
            return [:]
        }
        guard let box = try? AES.GCM.SealedBox(combined: sealedData),
              let plaintext = try? AES.GCM.open(box, using: key),
              let dict = try? JSONDecoder().decode([String: String].self, from: plaintext) else {
            return [:]
        }
        return dict
    }

    private func saveTokenMap(_ map: [String: String]) {
        guard let defaults,
              let key = getSymmetricKey(allowCreate: true),
              let plaintext = try? JSONEncoder().encode(map),
              let box = try? AES.GCM.seal(plaintext, using: key),
              let combined = box.combined else {
            return
        }
        defaults.set(combined, forKey: tokensDataKey)
    }

    public func token(for accountId: UUID) -> String {
        lock.lock()
        defer { lock.unlock() }
        return loadTokenMap()[accountId.uuidString] ?? ""
    }

    public func setToken(_ token: String, for accountId: UUID) {
        lock.lock()
        defer { lock.unlock() }
        var map = loadTokenMap()
        let trimmed = token.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            map.removeValue(forKey: accountId.uuidString)
        } else {
            map[accountId.uuidString] = trimmed
        }
        saveTokenMap(map)
    }

    public func deleteToken(for accountId: UUID) {
        setToken("", for: accountId)
    }

    // MARK: - ProviderDock Synced State

    public func loadProviderDockState() -> (accounts: [AccountConfig], snapshots: [UUID: QuotaSnapshot], updatedAt: Date, floatVisible: Bool)? {
        lock.lock()
        let raw = defaults?.string(forKey: providerDockStateKey)
        lock.unlock()
        guard let raw, let data = raw.data(using: .utf8),
              let payload = try? JSONDecoder().decode(ProviderDockWidgetPayload.self, from: data) else {
            return nil
        }

        let updatedAt = Date(timeIntervalSince1970: TimeInterval(payload.updatedAtEpochMs) / 1000.0)
        let useRemaining = payload.quotaDisplayMode == "remaining"
        let barWidthStyle = WidgetBarWidthStyle(rawValue: payload.widgetBarWidthStyle ?? "") ?? .fullWidth
        var accounts: [AccountConfig] = []
        var snapshots: [UUID: QuotaSnapshot] = [:]

        for (index, item) in payload.items.enumerated() {
            if item.quotaMode == "none" {
                continue
            }
            let uuid = deterministicUUID(for: item.id)
            let provider = mapProvider(item.providerId)
            let quotaMode: QuotaMode = {
                if item.quotaMode == "balance" { return .balance }
                let periods = item.windows.compactMap { $0.period }
                if !periods.isEmpty {
                    let has5h = periods.contains { $0 == "5h" || $0.hasSuffix("h") }
                    let hasWeekly = periods.contains("weekly")
                    let hasMonthly = periods.contains("monthly")
                    if has5h { return .fiveHourWeeklyMonthly }
                    if hasWeekly && hasMonthly { return .weeklyMonthly }
                    if hasMonthly { return .monthly }
                }
                if item.windows.count >= 3 { return .fiveHourWeeklyMonthly }
                if item.windows.count == 2 { return .weeklyMonthly }
                if item.windows.count == 1 { return .monthly }
                return item.quotaMode == "window" ? .fiveHourWeeklyMonthly : .balance
            }()

            let account = AccountConfig(
                id: uuid,
                name: item.name,
                provider: provider,
                quotaMode: quotaMode,
                isEnabled: true,
                sortOrder: index,
                refreshIntervalMinutes: max(1, item.refreshIntervalMinutes),
                widgetBarWidthStyle: barWidthStyle
            )
            accounts.append(account)

            var windows: [QuotaWindow] = []
            if !item.windows.isEmpty {
                for w in item.windows {
                    let hasPct = w.remainingPercent >= 0
                    let rem = max(0, min(100, w.remainingPercent))
                    let used = 100 - rem
                    let displayPct = useRemaining ? rem : used
                    let pctText = hasPct ? "\(displayPct)%" : "--"
                    let resetDate: Date? = {
                        if let ms = w.resetAtMs, ms > 0 {
                            return Date(timeIntervalSince1970: TimeInterval(ms) / 1000.0)
                        }
                        return parseResetDate(w.resetText)
                    }()
                    windows.append(QuotaWindow(
                        label: localizeWindowLabel(w.label, period: w.period),
                        usedPercent: hasPct ? Double(used) : nil,
                        barPercent: hasPct ? Double(displayPct) : nil,
                        remainingText: pctText,
                        detailText: w.resetText.isEmpty ? nil : localizeResetText(w.resetText),
                        resetDate: resetDate
                    ))
                }
            } else if !item.cardMetrics.isEmpty {
                for m in item.cardMetrics {
                    let isPct = m.kind == "percent" && m.remainingPercent >= 0
                    let rem = max(0, min(100, m.remainingPercent))
                    let used = 100 - rem
                    let displayPct = useRemaining ? rem : used
                    let localizedLabel = localizeMetricLabel(m.label)
                    windows.append(QuotaWindow(
                        label: localizedLabel,
                        usedPercent: isPct ? Double(used) : nil,
                        barPercent: isPct ? Double(displayPct) : nil,
                        remainingText: isPct ? "\(displayPct)%" : localizeMetricValue(m.value),
                        detailText: localizedLabel
                    ))
                }
            }

            let headline = windows.first?.remainingText ?? (item.balanceText.isEmpty ? String(localized: "待查询") : localizeMetricValue(item.balanceText))
            snapshots[uuid] = QuotaSnapshot(
                accountId: uuid,
                status: .ok,
                primaryHeadline: headline,
                windows: windows,
                updatedAt: updatedAt
            )
        }

        return (accounts, snapshots, updatedAt, payload.floatVisible ?? true)
    }

    private func localizeWindowLabel(_ raw: String, period: String?) -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if let p = period?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
            switch p {
            case "5h":
                return String(localized: "5小时")
            case "daily", "day", "1d":
                return String(localized: "每日")
            case "weekly", "week", "7d":
                return String(localized: "本周")
            case "monthly", "month", "30d":
                return String(localized: "本月")
            default:
                break
            }
        }
        switch trimmed {
        case "5小时":
            return String(localized: "5小时")
        case "每日":
            return String(localized: "每日")
        case "本周":
            return String(localized: "本周")
        case "本月":
            return String(localized: "本月")
        case "本周 / 月", "周 / 月":
            return String(localized: "本周 / 月")
        case "额度":
            return String(localized: "额度")
        case "余额":
            return String(localized: "余额")
        default:
            break
        }
        if trimmed.hasSuffix("小时"), let n = Int(trimmed.dropLast(2)) {
            return String(localized: "\(n)小时")
        }
        if trimmed.hasSuffix("天"), let n = Int(trimmed.dropLast(1)) {
            return String(localized: "\(n)天")
        }
        return raw
    }

    private func localizeMetricLabel(_ raw: String) -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        switch trimmed {
        case "余额":
            return String(localized: "余额")
        case "可用余额":
            return String(localized: "可用余额")
        case "套餐":
            return String(localized: "套餐")
        case "套餐到期":
            return String(localized: "套餐到期")
        case "硬性上限":
            return String(localized: "硬性上限")
        case "软性上限":
            return String(localized: "软性上限")
        case "累计已用":
            return String(localized: "累计已用")
        case "有效期至":
            return String(localized: "有效期至")
        case "状态":
            return String(localized: "状态")
        case "额度状态":
            return String(localized: "额度状态")
        case "其他额度":
            return String(localized: "其他额度")
        case "视频额度":
            return String(localized: "视频额度")
        case "充值":
            return String(localized: "充值")
        case "赠送":
            return String(localized: "赠送")
        case "月度剩余":
            return String(localized: "月度剩余")
        default:
            break
        }
        for (suffix, makeText) in [
            ("已用", { (base: String) in String(localized: "\(base)已用") }),
            ("用量", { (base: String) in String(localized: "\(base)用量") }),
            ("状态", { (base: String) in String(localized: "\(base)状态") }),
        ] {
            if trimmed.hasSuffix(suffix) {
                let base = String(trimmed.dropLast(suffix.count)).trimmingCharacters(in: .whitespaces)
                if !base.isEmpty {
                    return makeText(localizeWindowLabel(base, period: nil))
                }
            }
        }
        return localizeWindowLabel(raw, period: nil)
    }

    private func localizeResetText(_ raw: String) -> String {
        switch raw.trimmingCharacters(in: .whitespacesAndNewlines) {
        case "自动重置":
            return String(localized: "自动重置")
        case "月底重置":
            return String(localized: "月底重置")
        case "即将重置":
            return String(localized: "即将重置")
        default:
            return raw
        }
    }

    private func localizeMetricValue(_ raw: String) -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        switch trimmed {
        case "不限额度":
            return String(localized: "不限额度")
        case "不可用":
            return String(localized: "不可用")
        case "已受限":
            return String(localized: "已受限")
        case "待查询":
            return String(localized: "待查询")
        case "已超限":
            return String(localized: "已超限")
        default:
            break
        }
        for prefix in ["受限: ", "受限："] {
            if trimmed.hasPrefix(prefix) {
                let reason = String(trimmed.dropFirst(prefix.count))
                return String(localized: "受限: \(reason)")
            }
        }
        if trimmed.hasPrefix("余 ") {
            let amount = String(trimmed.dropFirst(2))
            return String(localized: "余 \(amount)")
        }
        return raw
    }

    private func parseResetDate(_ raw: String) -> Date? {
        let text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return nil }
        let cal = Calendar.current
        let now = Date()
        if text.contains("月底") {
            let comps = cal.dateComponents([.year, .month], from: now)
            if let start = cal.date(from: comps) {
                return cal.date(byAdding: .month, value: 1, to: start)
            }
        }
        let cleaned = text.replacingOccurrences(of: "重置", with: "").trimmingCharacters(in: .whitespaces)
        let dfFull = DateFormatter()
        dfFull.locale = Locale(identifier: "en_US_POSIX")
        for fmt in ["yyyy-MM-dd HH:mm", "yyyy年MM月dd日 HH:mm"] {
            dfFull.dateFormat = fmt
            if let d = dfFull.date(from: cleaned) { return d }
        }
        let year = cal.component(.year, from: now)
        for fmt in ["MM-dd HH:mm", "M-d HH:mm", "MM月dd日 HH:mm", "M月d日 HH:mm"] {
            dfFull.dateFormat = fmt
            if let partial = dfFull.date(from: cleaned) {
                var c = cal.dateComponents([.month, .day, .hour, .minute], from: partial)
                c.year = year
                if var d = cal.date(from: c) {
                    if d.timeIntervalSince(now) < -30 * 86400 {
                        c.year = year + 1
                        d = cal.date(from: c) ?? d
                    }
                    return d
                }
            }
        }
        return nil
    }

    private func deterministicUUID(for raw: String) -> UUID {
        let digest = SHA256.hash(data: Data(raw.utf8))
        let bytes = Array(digest.prefix(16))
        return UUID(uuid: (
            bytes[0], bytes[1], bytes[2], bytes[3],
            bytes[4], bytes[5], bytes[6], bytes[7],
            bytes[8], bytes[9], bytes[10], bytes[11],
            bytes[12], bytes[13], bytes[14], bytes[15]
        ))
    }

    private func mapProvider(_ id: String) -> ProviderType {
        switch id.lowercased() {
        case "opencode": return .opencode
        case "stepfun": return .stepfun
        case "deepseek": return .deepseek
        case "command", "commandcode": return .commandCode
        case "grok": return .grok
        case "glm": return .glm
        case "minimax": return .minimax
        case "mimo": return .mimo
        default: return .opencode
        }
    }
}

private struct ProviderDockWidgetPayload: Codable {
    let updatedAtEpochMs: Int64
    let quotaDisplayMode: String
    let widgetBarWidthStyle: String?
    let floatVisible: Bool?  // New field: controls desktop widget visibility
    let items: [ProviderDockWidgetItem]
}

private struct ProviderDockWidgetItem: Codable {
    let id: String
    let providerId: String
    let name: String
    let quotaMode: String
    let refreshIntervalMinutes: Int
    let balanceText: String
    let windows: [ProviderDockWidgetWindow]
    let cardMetrics: [ProviderDockWidgetMetric]
}

private struct ProviderDockWidgetWindow: Codable {
    let label: String
    let remainingPercent: Int
    let resetText: String
    let period: String?
    let resetAtMs: Int64?
}

private struct ProviderDockWidgetMetric: Codable {
    let label: String
    let value: String
    let kind: String
    let remainingPercent: Int
}
