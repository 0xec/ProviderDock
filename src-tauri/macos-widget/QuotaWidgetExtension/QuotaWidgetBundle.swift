import WidgetKit
import SwiftUI
import AppIntents

// MARK: - Interactive Refresh Intent

struct RefreshQuotaIntent: AppIntent {
    static let title: LocalizedStringResource = "刷新 Plan 额度"
    static let description = IntentDescription("立即重新查询所有已启用的模型 Plan 额度。")

    func perform() async throws -> some IntentResult {
        DistributedNotificationCenter.default().postNotificationName(
            Notification.Name("com.agent.provider.dock.refreshQuotas"),
            object: nil,
            userInfo: nil,
            deliverImmediately: true
        )
        let accounts = SharedStore.shared.loadAccounts()
            .filter(\.isEnabled)
            .sorted { $0.sortOrder < $1.sortOrder }
        if !accounts.isEmpty {
            let fetched = await QuotaAPIClient.shared.fetchAll(accounts: accounts)
            var current = SharedStore.shared.loadSnapshots()
            for (k, v) in fetched {
                current[k] = v
            }
            SharedStore.shared.saveSnapshots(current)
        }
        return .result()
    }
}

// MARK: - Timeline Entry

struct QuotaWidgetEntry: TimelineEntry {
    let date: Date
    let accounts: [AccountConfig]
    let snapshots: [UUID: QuotaSnapshot]

    var latestUpdatedAt: Date {
        accounts.compactMap { snapshots[$0.id]?.updatedAt }.max() ?? date
    }
}

// MARK: - Timeline Provider

struct QuotaTimelineProvider: TimelineProvider {
    func placeholder(in context: Context) -> QuotaWidgetEntry {
        QuotaWidgetEntry(
            date: Date(),
            accounts: Self.sampleAccounts,
            snapshots: Self.sampleSnapshots
        )
    }

    func getSnapshot(in context: Context, completion: @escaping (QuotaWidgetEntry) -> Void) {
        if let synced = SharedStore.shared.loadProviderDockState() {
            // Check if float widget is visible - if not, show empty state
            if !synced.floatVisible {
                completion(placeholder(in: context))
                return
            }
            if synced.accounts.isEmpty && context.isPreview {
                completion(placeholder(in: context))
                return
            }
            completion(QuotaWidgetEntry(
                date: synced.updatedAt,
                accounts: synced.accounts,
                snapshots: synced.snapshots
            ))
            return
        }
        let accounts = SharedStore.shared.loadAccounts()
            .filter(\.isEnabled)
            .sorted { $0.sortOrder < $1.sortOrder }
        let snapshots = SharedStore.shared.loadSnapshots()
        if accounts.isEmpty && context.isPreview {
            completion(placeholder(in: context))
            return
        }
        let lastUpdated = accounts.compactMap { snapshots[$0.id]?.updatedAt }.max() ?? Date()
        completion(QuotaWidgetEntry(
            date: lastUpdated,
            accounts: accounts,
            snapshots: snapshots
        ))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<QuotaWidgetEntry>) -> Void) {
        nonisolated(unsafe) let finish = completion
        if let synced = SharedStore.shared.loadProviderDockState() {
            // Check if float widget is visible - if not, show empty state
            if !synced.floatVisible {
                let entry = QuotaWidgetEntry(date: Date(), accounts: [], snapshots: [:])
                finish(Timeline(entries: [entry], policy: .never))
                return
            }
            let now = Date()
            let minInterval = synced.accounts.map { TimeInterval(max(1, $0.refreshIntervalMinutes) * 60) }.min() ?? 900
            let nextUpdate = max(now.addingTimeInterval(60), now.addingTimeInterval(minInterval))
            let entry = QuotaWidgetEntry(
                date: synced.updatedAt,
                accounts: synced.accounts,
                snapshots: synced.snapshots
            )
            finish(Timeline(entries: [entry], policy: .after(nextUpdate)))
            return
        }
        Task {
            let accounts = SharedStore.shared.loadAccounts()
                .filter(\.isEnabled)
                .sorted { $0.sortOrder < $1.sortOrder }

            let now = Date()
            var snapshots = SharedStore.shared.loadSnapshots()
            let dueAccounts = accounts.filter { account in
                guard let snap = snapshots[account.id] else { return true }
                let interval = TimeInterval(max(5, account.refreshIntervalMinutes) * 60)
                return now.timeIntervalSince(snap.updatedAt) >= max(0, interval - 30)
            }
            if !dueAccounts.isEmpty {
                let fetched = await QuotaAPIClient.shared.fetchAll(accounts: dueAccounts)
                for (id, snap) in fetched {
                    snapshots[id] = snap
                }
                SharedStore.shared.saveSnapshots(snapshots)
            }

            let afterFetchNow = Date()
            let entry = QuotaWidgetEntry(
                date: afterFetchNow,
                accounts: accounts,
                snapshots: snapshots
            )
            let nextDue = accounts.map { account -> Date in
                let base = snapshots[account.id]?.updatedAt ?? afterFetchNow
                let interval = TimeInterval(max(5, account.refreshIntervalMinutes) * 60)
                return base.addingTimeInterval(interval)
            }.min() ?? afterFetchNow.addingTimeInterval(900)
            let nextUpdate = max(afterFetchNow.addingTimeInterval(60), nextDue)
            finish(Timeline(entries: [entry], policy: .after(nextUpdate)))
        }
    }

    static var sampleAccounts: [AccountConfig] {
        [
            AccountConfig(id: UUID(uuidString: "00000000-0000-0000-0000-000000000001")!, name: "OpenCode", provider: .opencode, quotaMode: .fiveHourWeeklyMonthly),
            AccountConfig(id: UUID(uuidString: "00000000-0000-0000-0000-000000000002")!, name: "DeepSeek", provider: .deepseek, quotaMode: .balance),
            AccountConfig(id: UUID(uuidString: "00000000-0000-0000-0000-000000000003")!, name: String(localized: "GLM 智谱"), provider: .glm, quotaMode: .fiveHourWeeklyMonthly),
            AccountConfig(id: UUID(uuidString: "00000000-0000-0000-0000-000000000004")!, name: "StepFun", provider: .stepfun, quotaMode: .monthly)
        ]
    }

    static var sampleSnapshots: [UUID: QuotaSnapshot] {
        let ids = sampleAccounts.map(\.id)
        return [
            ids[0]: QuotaSnapshot(accountId: ids[0], status: .ok, primaryHeadline: "5h 78%", windows: [
                QuotaWindow(label: "5h", usedPercent: 22, remainingText: "78%"),
                QuotaWindow(label: String(localized: "本周"), usedPercent: 45, remainingText: "55%"),
                QuotaWindow(label: String(localized: "本月"), usedPercent: 31, remainingText: "69%")
            ]),
            ids[1]: QuotaSnapshot(accountId: ids[1], status: .ok, primaryHeadline: "¥110.00", windows: [
                QuotaWindow(label: String(localized: "余额"), remainingText: "¥110.00")
            ]),
            ids[2]: QuotaSnapshot(accountId: ids[2], status: .ok, primaryHeadline: "5h 58%", windows: [
                QuotaWindow(label: "5h", usedPercent: 42, remainingText: "58%"),
                QuotaWindow(label: String(localized: "本周"), usedPercent: 18, remainingText: "82%")
            ]),
            ids[3]: QuotaSnapshot(accountId: ids[3], status: .ok, primaryHeadline: "85%", windows: [
                QuotaWindow(label: String(localized: "本月"), usedPercent: 15, remainingText: "85%")
            ])
        ]
    }
}

// MARK: - Widget View

struct QuotaWidgetEntryView: View {
    @Environment(\.widgetFamily) private var family
    let entry: QuotaWidgetEntry

    var body: some View {
        Group {
            if entry.accounts.isEmpty {
                emptyState
            } else {
                switch family {
                case .systemSmall:
                    smallView
                case .systemMedium:
                    mediumView
                case .systemLarge:
                    largeView
                default:
                    mediumView
                }
            }
        }
        .containerBackground(.fill.tertiary, for: .widget)
    }

    // MARK: Empty State

    private var emptyState: some View {
        VStack(spacing: 6) {
            Image(systemName: "key.fill")
                .font(.title2)
                .foregroundStyle(.secondary)
            Text(String(localized: "暂未配置 Token"))
                .font(.caption.bold())
            Text("打开「ProviderDock」App 添加")
                .font(.caption2)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
        }
        .padding()
    }

    // MARK: Small Widget (1-2 accounts)

    private var smallView: some View {
        let smallUpdatedAt = entry.accounts.first.flatMap { entry.snapshots[$0.id]?.updatedAt } ?? entry.latestUpdatedAt
        return VStack(alignment: .leading, spacing: 6) {
            headerBar(title: String(localized: "Plan 额度"), relativeTo: smallUpdatedAt)

            if let first = entry.accounts.first {
                let snap = entry.snapshots[first.id]
                HStack(spacing: 5) {
                    ProviderIconView(provider: first.provider, size: 14)
                        .foregroundStyle(first.provider.accentColor)
                    Text(first.name)
                        .font(.caption.bold())
                        .lineLimit(1)
                    Spacer()
                }

                if let snap, !snap.windows.isEmpty {
                    ForEach(Array(snap.windows.prefix(3).enumerated()), id: \.offset) { _, win in
                        CompactWindowRow(window: win, accent: first.provider.accentColor)
                    }
                } else {
                    Text(snap?.primaryHeadline ?? String(localized: "等待刷新"))
                        .font(.headline.monospacedDigit())
                        .foregroundStyle(snap?.isError == true ? .red : .primary)
                        .lineLimit(1)
                        .minimumScaleFactor(0.75)
                }
            }

            Spacer(minLength: 0)

            if entry.accounts.count > 1 {
                let second = entry.accounts[1]
                let snap2 = entry.snapshots[second.id]
                Divider()
                HStack(spacing: 4) {
                    ProviderIconView(provider: second.provider, size: 11)
                        .foregroundStyle(second.provider.accentColor)
                    Text(second.name)
                        .font(.caption2)
                        .lineLimit(1)
                    Spacer()
                    Text(snap2?.primaryHeadline ?? "...")
                        .font(.caption2.bold().monospacedDigit())
                        .lineLimit(1)
                }
            }
        }
    }

    // MARK: Medium Widget (up to 3 accounts)

    private var mediumView: some View {
        VStack(alignment: .leading, spacing: 6) {
            headerBar(title: "ProviderDock")

            ForEach(entry.accounts.prefix(3)) { account in
                AccountWidgetRow(account: account, snapshot: entry.snapshots[account.id])
                if account.id != entry.accounts.prefix(3).last?.id {
                    Divider().opacity(0.5)
                }
            }
            Spacer(minLength: 0)

            HStack(spacing: 4) {
                Text(String(localized: "更新于 \(entry.latestUpdatedAt.formatted(date: .omitted, time: .shortened))"))
                Text("·")
                relativeAgoText(entry.latestUpdatedAt)
                Spacer()
            }
            .font(.system(size: 9).monospacedDigit())
            .foregroundStyle(.tertiary)
        }
    }

    // MARK: Large Widget (up to 6 accounts)

    private var largeView: some View {
        VStack(alignment: .leading, spacing: 8) {
            headerBar(title: "ProviderDock")

            ForEach(entry.accounts.prefix(6)) { account in
                AccountWidgetRow(account: account, snapshot: entry.snapshots[account.id], showDetail: true)
                if account.id != entry.accounts.prefix(6).last?.id {
                    Divider().opacity(0.5)
                }
            }

            Spacer(minLength: 0)

            HStack(spacing: 4) {
                Text(String(localized: "更新于 \(entry.latestUpdatedAt.formatted(date: .omitted, time: .shortened))"))
                Text("·")
                relativeAgoText(entry.latestUpdatedAt)
                Spacer()
                if entry.accounts.count > 6 {
                    Text(String(localized: "+\(entry.accounts.count - 6) 个"))
                        .foregroundStyle(.secondary)
                }
            }
            .font(.caption2.monospacedDigit())
            .foregroundStyle(.tertiary)
        }
    }

    // MARK: Header Bar with Interactive Refresh

    private func headerBar(title: String, relativeTo updatedAt: Date? = nil) -> some View {
        HStack(spacing: 4) {
            Text(title)
                .font(.caption2.weight(.semibold))
                .foregroundStyle(.secondary)
                .lineLimit(1)
            Spacer()
            if let updatedAt {
                relativeAgoText(updatedAt)
                    .font(.system(size: 9).monospacedDigit())
                    .foregroundStyle(.tertiary)
                    .lineLimit(1)
            }
            Button(intent: RefreshQuotaIntent()) {
                Image(systemName: "arrow.clockwise")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
            .buttonStyle(.plain)
        }
    }

    private func relativeAgoText(_ date: Date) -> Text {
        let suffix = Bundle.main.preferredLocalizations.first?.hasPrefix("en") == true ? " ago" : "前"
        return Text(date, style: .relative) + Text(suffix)
    }
}

// MARK: - Widget Subviews

struct AccountWidgetRow: View {
    let account: AccountConfig
    let snapshot: QuotaSnapshot?
    var showDetail: Bool = false

    var body: some View {
        HStack(spacing: 6) {
            ProviderIconView(provider: account.provider, size: 15)
                .foregroundStyle(account.provider.accentColor)
                .frame(width: 18)

            VStack(alignment: .leading, spacing: 1) {
                Text(account.name)
                    .font(.caption.bold())
                    .lineLimit(1)
                Text(String(localized: "\(account.quotaMode.shortTag) · 每\(account.refreshIntervalMinutes)m"))
                    .font(.system(size: 9))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
            }
            .frame(width: 78, alignment: .leading)

            Spacer(minLength: 0)

            if let snapshot {
                if snapshot.isError {
                    Text(snapshot.primaryHeadline)
                        .font(.caption2)
                        .foregroundStyle(.red)
                        .lineLimit(1)
                } else if snapshot.windows.isEmpty {
                    Text(snapshot.primaryHeadline)
                        .font(.caption.bold().monospacedDigit())
                        .lineLimit(1)
                        .minimumScaleFactor(0.8)
                } else if account.quotaMode == .balance && snapshot.windows.allSatisfy({ $0.usedPercent == nil })
                    || snapshot.windows.allSatisfy({ $0.usedPercent == nil }) {
                    HStack(spacing: 10) {
                        ForEach(Array(snapshot.windows.prefix(3).enumerated()), id: \.offset) { _, win in
                            VStack(alignment: .trailing, spacing: 1) {
                                Text(win.remainingText)
                                    .font(.subheadline.bold().monospacedDigit())
                                    .foregroundStyle(account.provider.accentColor)
                                    .lineLimit(1)
                                    .minimumScaleFactor(0.8)
                                if let detail = compactBalanceDetail(win.detailText, multiColumn: snapshot.windows.count > 1 || !showDetail) {
                                    Text(detail)
                                        .font(.system(size: 9).monospacedDigit())
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                        .minimumScaleFactor(0.8)
                                }
                            }
                        }
                    }
                } else {
                    let visibleWindows = Array(snapshot.windows.prefix(3))
                    HStack(alignment: .top, spacing: 6) {
                        if visibleWindows.count == 1 && account.widgetBarWidthStyle == .halfWidth {
                            Color.clear
                                .frame(maxWidth: .infinity)
                                .frame(height: 0)
                        }
                        ForEach(Array(visibleWindows.enumerated()), id: \.offset) { _, win in
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 2) {
                                    Text(win.label)
                                        .font(.system(size: 9))
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                        .minimumScaleFactor(0.75)
                                    Text(win.remainingText)
                                        .font(.system(size: 10, weight: .semibold).monospacedDigit())
                                        .foregroundStyle(win.statusColor)
                                        .lineLimit(1)
                                        .minimumScaleFactor(0.7)
                                }
                                if let pct = win.barPercent ?? win.usedPercent {
                                    QuotaProgressBar(usedPercent: pct, color: win.statusColor)
                                }
                                // 进度条下方始终保留一行高度，即使无重置信息也渲染空行
                                if showDetail, let reset = win.resetDate {
                                    if reset > Date() {
                                        (Text(reset, style: .relative) + Text(String(localized: "重置")))
                                            .font(.system(size: 8.5).monospacedDigit())
                                            .foregroundStyle(.tertiary)
                                            .lineLimit(1)
                                            .minimumScaleFactor(0.8)
                                    } else {
                                        Text(String(localized: "即将重置"))
                                            .font(.system(size: 8.5).monospacedDigit())
                                            .foregroundStyle(.tertiary)
                                            .lineLimit(1)
                                            .minimumScaleFactor(0.8)
                                    }
                                } else if showDetail, let detail = win.detailText, !detail.isEmpty {
                                    Text(detail)
                                        .font(.system(size: 8.5).monospacedDigit())
                                        .foregroundStyle(.tertiary)
                                        .lineLimit(1)
                                        .minimumScaleFactor(0.8)
                                } else {
                                    Text(" ")
                                        .font(.system(size: 8.5).monospacedDigit())
                                        .hidden()
                                }
                            }
                            // 各列等分剩余宽度：3 个窗口各占 1/3，2 个各占 1/2，1 个可按设置占满或与双栏同宽
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                    .layoutPriority(1)
                }
            } else {
                Text(String(localized: "未查询"))
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
        }
    }

    private func widgetResetText(_ date: Date) -> String {
        let diff = Int(date.timeIntervalSinceNow)
        if diff <= 0 { return String(localized: "即将重置") }
        let hours = diff / 3600
        let mins = (diff % 3600) / 60
        if hours >= 24 {
            let days = hours / 24
            let remHours = hours % 24
            return remHours > 0 ? String(localized: "\(days)天\(remHours)h重置") : String(localized: "\(days)天重置")
        }
        if hours > 0 {
            return String(localized: "\(hours)h\(mins)m重置")
        }
        return String(localized: "\(max(1, mins))m重置")
    }

    private func compactBalanceDetail(_ detail: String?, multiColumn: Bool) -> String? {
        guard let detail, !detail.isEmpty else { return nil }
        if multiColumn {
            for marker in [String(localized: "赠送 "), "赠送 ", "Bonus "] {
                if let range = detail.range(of: marker) {
                    return String(detail[range.lowerBound...])
                }
            }
        }
        return detail
    }
}

struct CompactWindowRow: View {
    let window: QuotaWindow
    let accent: Color

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Text(window.label)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                Spacer(minLength: 2)
                Text(window.remainingText)
                    .font(.caption2.bold().monospacedDigit())
                    .foregroundStyle(window.usedPercent == nil ? accent : window.statusColor)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
            }
            if let pct = window.barPercent ?? window.usedPercent {
                QuotaProgressBar(usedPercent: pct, color: window.statusColor)
                // 进度条下方保留一行高度，保持行距稳定
                Text(" ")
                    .font(.system(size: 9).monospacedDigit())
                    .hidden()
            } else if let detail = window.detailText, !detail.isEmpty {
                Text(detail)
                    .font(.system(size: 9).monospacedDigit())
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
            }
        }
    }
}

// MARK: - Widget Definition & Bundle

struct QuotaWidget: Widget {
    let kind: String = "QuotaWidget"

    var body: some WidgetConfiguration {
        StaticConfiguration(kind: kind, provider: QuotaTimelineProvider()) { entry in
            QuotaWidgetEntryView(entry: entry)
        }
        .configurationDisplayName("ProviderDock")
        .description(String(localized: "实时查看 OpenCode、StepFun、DeepSeek、Command Code、Grok、GLM、MiniMax、小米 MiMo 的 Plan 额度与余额。"))
        .supportedFamilies([.systemSmall, .systemMedium, .systemLarge])
    }
}

@main
struct QuotaWidgetBundle: WidgetBundle {
    var body: some Widget {
        QuotaWidget()
    }
}
