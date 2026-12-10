import Foundation
import SwiftUI
import AppKit
import WidgetKit

// MARK: - Provider Type

public enum ProviderType: String, Codable, CaseIterable, Identifiable, Sendable {
    case opencode
    case stepfun
    case deepseek
    case commandCode
    case grok
    case glm
    case minimax
    case mimo

    public var id: String { rawValue }

    public var displayName: String {
        switch self {
        case .opencode: return "OpenCode"
        case .stepfun: return String(localized: "StepFun 阶跃星辰")
        case .deepseek: return "DeepSeek"
        case .commandCode: return "Command Code"
        case .grok: return "Grok (xAI)"
        case .glm: return String(localized: "GLM 智谱")
        case .minimax: return "MiniMax"
        case .mimo: return String(localized: "小米 MiMo")
        }
    }

    public var shortName: String {
        switch self {
        case .opencode: return "OpenCode"
        case .stepfun: return "StepFun"
        case .deepseek: return "DeepSeek"
        case .commandCode: return "Command Code"
        case .grok: return "Grok"
        case .glm: return "GLM"
        case .minimax: return "MiniMax"
        case .mimo: return String(localized: "小米 MiMo")
        }
    }

    public var symbolName: String {
        switch self {
        case .opencode: return "square.inset.filled"
        case .stepfun: return "stairs"
        case .deepseek: return "fish.fill"
        case .commandCode: return "command"
        case .grok: return "bolt.fill"
        case .glm: return "z.square.fill"
        case .minimax: return "waveform"
        case .mimo: return "infinity"
        }
    }

    public var svgMarkup: String? {
        switch self {
        case .opencode:
            return ##"<svg fill="#000" fill-rule="evenodd" width="24" height="24" viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg"><path d="M16 6H8v12h8V6zm4 16H4V2h16v20z"/></svg>"##
        case .stepfun:
            return ##"<svg fill="#000" fill-rule="evenodd" width="24" height="24" viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg"><path d="M12 0C5.372 0 0 5.372 0 12s5.372 12 12 12 12-5.372 12-12S18.628 0 12 0zM8.762 19.614H4.376v-4.386h4.386v4.386zm5.423 0H9.798v-4.386h4.387v4.386zm0-5.42H9.798V9.81h4.387v4.386zm0-5.418H9.798V4.39h4.387v4.386zm5.422-.004h-4.386V4.386h4.386v4.386z"/></svg>"##
        case .deepseek:
            return ##"<svg fill="#000" fill-rule="evenodd" width="24" height="24" viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg"><path d="M23.748 4.482c-.254-.124-.364.113-.512.234-.051.039-.094.09-.137.136-.372.397-.806.657-1.373.626-.829-.046-1.537.214-2.163.848-.133-.782-.575-1.248-1.247-1.548-.352-.156-.708-.311-.955-.65-.172-.241-.219-.51-.305-.774-.055-.16-.11-.323-.293-.35-.2-.031-.278.136-.356.276-.313.572-.434 1.202-.422 1.84.027 1.436.633 2.58 1.838 3.393.137.093.172.187.129.323-.082.28-.18.552-.266.833-.055.179-.137.217-.329.14a5.526 5.526 0 01-1.736-1.18c-.857-.828-1.631-1.742-2.597-2.458a11.365 11.365 0 00-.689-.471c-.985-.957.13-1.743.388-1.836.27-.098.093-.432-.779-.428-.872.004-1.67.295-2.687.684a3.055 3.055 0 01-.465.137 9.597 9.597 0 00-2.883-.102c-1.885.21-3.39 1.102-4.497 2.623C.082 8.606-.231 10.684.152 12.85c.403 2.284 1.569 4.175 3.36 5.653 1.858 1.533 3.997 2.284 6.438 2.14 1.482-.085 3.133-.284 4.994-1.86.47.234.962.327 1.78.397.63.059 1.236-.03 1.705-.128.735-.156.684-.837.419-.961-2.155-1.004-1.682-.595-2.113-.926 1.096-1.296 2.746-2.642 3.392-7.003.05-.347.007-.565 0-.845-.004-.17.035-.237.23-.256a4.173 4.173 0 001.545-.475c1.396-.763 1.96-2.015 2.093-3.517.02-.23-.004-.467-.247-.588zM11.581 18c-2.089-1.642-3.102-2.183-3.52-2.16-.392.024-.321.471-.235.763.09.288.207.486.371.739.114.167.192.416-.113.603-.673.416-1.842-.14-1.897-.167-1.361-.802-2.5-1.86-3.301-3.307-.774-1.393-1.224-2.887-1.298-4.482-.02-.386.093-.522.477-.592a4.696 4.696 0 011.529-.039c2.132.312 3.946 1.265 5.468 2.774.868.86 1.525 1.887 2.202 2.891.72 1.066 1.494 2.082 2.48 2.914.348.292.625.514.891.677-.802.09-2.14.11-3.054-.614zm1-6.44a.306.306 0 01.415-.287.302.302 0 01.2.288.306.306 0 01-.31.307.303.303 0 01-.304-.308zm3.11 1.596c-.2.081-.399.151-.59.16a1.245 1.245 0 01-.798-.254c-.274-.23-.47-.358-.552-.758a1.73 1.73 0 01.016-.588c.07-.327-.008-.537-.239-.727-.187-.156-.426-.199-.688-.199a.559.559 0 01-.254-.078c-.11-.054-.2-.19-.114-.358.028-.054.16-.186.192-.21.356-.202.767-.136 1.146.016.352.144.618.408 1.001.782.391.451.462.576.685.914.176.265.336.537.445.848.067.195-.019.354-.25.452z"/></svg>"##
        case .commandCode:
            return nil
        case .grok:
            return ##"<svg fill="#000" fill-rule="evenodd" width="24" height="24" viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg"><path d="M9.27 15.29l7.978-5.897c.391-.29.95-.177 1.137.272.98 2.369.542 5.215-1.41 7.169-1.951 1.954-4.667 2.382-7.149 1.406l-2.711 1.257c3.889 2.661 8.611 2.003 11.562-.953 2.341-2.344 3.066-5.539 2.388-8.42l.006.007c-.983-4.232.242-5.924 2.75-9.383.06-.082.12-.164.179-.248l-3.301 3.305v-.01L9.267 15.292M7.623 16.723c-2.792-2.67-2.31-6.801.071-9.184 1.761-1.763 4.647-2.483 7.166-1.425l2.705-1.25a7.808 7.808 0 00-1.829-1A8.975 8.975 0 005.984 5.83c-2.533 2.536-3.33 6.436-1.962 9.764 1.022 2.487-.653 4.246-2.34 6.022-.599.63-1.199 1.259-1.682 1.925l7.62-6.815"/></svg>"##
        case .glm:
            return ##"<svg fill="#000" fill-rule="evenodd" width="24" height="24" viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg"><path d="M12.105 2L9.927 4.953H.653L2.83 2h9.276zM23.254 19.048L21.078 22h-9.242l2.174-2.952h9.244zM24 2L9.264 22H0L14.736 2H24z"/></svg>"##
        case .minimax:
            return ##"<svg fill="#000" fill-rule="evenodd" width="24" height="24" viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg"><path d="M16.278 2c1.156 0 2.093.927 2.093 2.07v12.501a.74.74 0 00.744.709.74.74 0 00.743-.709V9.099a2.06 2.06 0 012.071-2.049A2.06 2.06 0 0124 9.1v6.561a.649.649 0 01-.652.645.649.649 0 01-.653-.645V9.1a.762.762 0 00-.766-.758.762.762 0 00-.766.758v7.472a2.037 2.037 0 01-2.048 2.026 2.037 2.037 0 01-2.048-2.026v-12.5a.785.785 0 00-.788-.753.785.785 0 00-.789.752l-.001 15.904A2.037 2.037 0 0113.441 22a2.037 2.037 0 01-2.048-2.026V18.04c0-.356.292-.645.652-.645.36 0 .652.289.652.645v1.934c0 .263.142.506.372.638.23.131.514.131.744 0a.734.734 0 00.372-.638V4.07c0-1.143.937-2.07 2.093-2.07zm-5.674 0c1.156 0 2.093.927 2.093 2.07v11.523a.648.648 0 01-.652.645.648.648 0 01-.652-.645V4.07a.785.785 0 00-.789-.78.785.785 0 00-.789.78v14.013a2.06 2.06 0 01-2.07 2.048 2.06 2.06 0 01-2.071-2.048V9.1a.762.762 0 00-.766-.758.762.762 0 00-.766.758v3.8a2.06 2.06 0 01-2.071 2.049A2.06 2.06 0 010 12.9v-1.378c0-.357.292-.646.652-.646.36 0 .653.29.653.646V12.9c0 .418.343.757.766.757s.766-.339.766-.757V9.099a2.06 2.06 0 012.07-2.048 2.06 2.06 0 012.071 2.048v8.984c0 .419.343.758.767.758.423 0 .766-.339.766-.758V4.07c0-1.143.937-2.07 2.093-2.07z"/></svg>"##
        case .mimo:
            return ##"<svg fill="#000" width="24" height="24" viewBox="382 0 60 57" xmlns="http://www.w3.org/2000/svg"><path d="M419.855 45.4202C412.958 48.7362 404.439 47.4407 398.863 41.8597C393.286 36.283 391.987 27.7635 395.302 20.8655C396.203 18.9952 395.615 16.743 393.951 15.499C391.721 13.8303 388.534 14.6367 387.337 17.1506C382.503 27.3302 384.433 39.8607 392.647 48.0756C400.861 56.2906 413.391 58.221 423.57 53.3864C426.083 52.1938 426.885 49.0022 425.221 46.7715C423.977 45.1071 421.725 44.5194 419.855 45.4202ZM431.076 9.64344C422.862 1.4285 410.333 -0.501905 400.154 4.33268C397.64 5.52524 396.838 8.71684 398.502 10.9475C399.746 12.612 401.998 13.1997 403.868 12.2988C410.766 8.98281 419.285 10.2783 424.861 15.8593C430.437 21.4361 431.737 29.9556 428.421 36.8535C427.52 38.7239 428.108 40.976 429.772 42.2201C432.003 43.8888 435.19 43.0823 436.387 40.5685C441.221 30.3888 439.291 17.8541 431.076 9.64344Z"/></svg>"##
        }
    }

    public var accentColorHex: String {
        switch self {
        case .opencode: return "#10B981"
        case .stepfun: return "#6366F1"
        case .deepseek: return "#3B82F6"
        case .commandCode: return "#F59E0B"
        case .grok: return "#EC4899"
        case .glm: return "#8B5CF6"
        case .minimax: return "#F43F5E"
        case .mimo: return "#FF6900"
        }
    }

    public var accentColor: Color {
        Color(hex: accentColorHex) ?? .accentColor
    }

    public var defaultQuotaMode: QuotaMode {
        switch self {
        case .opencode: return .fiveHourWeeklyMonthly
        case .stepfun: return .monthly
        case .deepseek: return .balance
        case .commandCode: return .fiveHourWeeklyMonthly
        case .grok: return .balance
        case .glm: return .fiveHourWeeklyMonthly
        case .minimax: return .fiveHourWeeklyMonthly
        case .mimo: return .monthly
        }
    }

    public var supportedQuotaModes: [QuotaMode] {
        switch self {
        case .opencode: return [.fiveHourWeeklyMonthly, .weeklyMonthly, .monthly]
        case .stepfun: return [.fiveHourWeeklyMonthly, .weeklyMonthly, .monthly, .balance]
        case .deepseek: return [.balance]
        case .commandCode: return [.fiveHourWeeklyMonthly, .weeklyMonthly, .monthly, .balance]
        case .grok: return [.balance, .monthly]
        case .glm: return [.fiveHourWeeklyMonthly, .weeklyMonthly, .monthly]
        case .minimax: return [.fiveHourWeeklyMonthly, .weeklyMonthly]
        case .mimo: return [.monthly, .balance]
        }
    }

    public var defaultEndpointHint: String {
        switch self {
        case .opencode: return "https://opencode.ai/zen/go/v1/usage"
        case .stepfun: return "https://api.stepfun.com/v1/accounts"
        case .deepseek: return "https://api.deepseek.com/user/balance"
        case .commandCode: return "https://api.commandcode.ai/alpha/billing/credits"
        case .grok: return "https://management-api.x.ai/v1/billing/teams/{team_id}/prepaid/balance"
        case .glm: return "https://open.bigmodel.cn/api/monitor/usage/quota/limit"
        case .minimax: return "https://api.minimaxi.com/v1/token_plan/remains"
        case .mimo: return "https://token-plan-cn.xiaomimimo.com/v1/platform/token_plan"
        }
    }

    public var secondaryEndpointHint: String? {
        switch self {
        case .stepfun: return "https://platform.stepfun.com/api/step.openapi.devcenter.Dashboard/QueryStepPlanRateLimit"
        case .commandCode: return "https://api.commandcode.ai/alpha/billing/subscriptions"
        case .grok: return "https://management-api.x.ai/v1/billing/teams/{team_id}/postpaid/invoice/preview"
        case .minimax: return "https://api.minimax.io/v1/api/openplatform/coding_plan/remains"
        case .mimo: return "https://api.xiaomimimo.com/v1/platform/balance"
        default: return nil
        }
    }

    public var tokenPlaceholder: String {
        switch self {
        case .opencode: return "OpenCode Go API Key (Bearer)"
        case .stepfun: return String(localized: "StepFun API Key 或 Oasis-Token（均可查额度）")
        case .deepseek: return "DeepSeek API Key (sk-...)"
        case .commandCode: return "Command Code API Key (cmd_... / user_...)"
        case .grok: return "xAI Management API Key"
        case .glm: return String(localized: "智谱 API Key (无需 Bearer 前缀)")
        case .minimax: return "MiniMax Coding Plan API Key (sk-cp-...)"
        case .mimo: return String(localized: "MiMo Token Plan (tp-...) 或余额 Key (sk-...)")
        }
    }

    public var requiresTeamId: Bool {
        self == .grok
    }

    public var supportsOrgAndProject: Bool {
        self == .glm
    }
}

// MARK: - Quota Mode

public enum QuotaMode: String, Codable, CaseIterable, Identifiable, Sendable {
    case fiveHourWeeklyMonthly
    case balance
    case weeklyMonthly
    case monthly

    public var id: String { rawValue }

    public var displayName: String {
        switch self {
        case .fiveHourWeeklyMonthly: return String(localized: "5小时 / 周 / 月")
        case .balance: return String(localized: "余额")
        case .weeklyMonthly: return String(localized: "周 / 月")
        case .monthly: return String(localized: "月")
        }
    }

    public var shortTag: String {
        switch self {
        case .fiveHourWeeklyMonthly: return String(localized: "5h·周·月")
        case .balance: return String(localized: "余额")
        case .weeklyMonthly: return String(localized: "周·月")
        case .monthly: return String(localized: "月")
        }
    }
}

public enum WidgetBarWidthStyle: String, Codable, CaseIterable, Identifiable, Sendable {
    case fullWidth
    case halfWidth

    public var id: String { rawValue }

    public var displayName: String {
        switch self {
        case .fullWidth: return String(localized: "横向拉满")
        case .halfWidth: return String(localized: "与双栏同宽")
        }
    }
}

// MARK: - Account Config

public struct AccountConfig: Codable, Identifiable, Hashable, Sendable {
    public static let defaultRefreshIntervalMinutes = 15
    public static let supportedRefreshIntervals = [5, 15, 30, 60]

    public var id: UUID
    public var name: String
    public var provider: ProviderType
    public var quotaMode: QuotaMode
    public var customEndpoint: String
    public var teamOrOrgId: String
    public var projectId: String
    public var customHeadersJSON: String
    public var isEnabled: Bool
    public var sortOrder: Int
    public var refreshIntervalMinutes: Int
    public var widgetBarWidthStyle: WidgetBarWidthStyle

    enum CodingKeys: String, CodingKey {
        case id
        case name
        case provider
        case quotaMode
        case customEndpoint
        case teamOrOrgId
        case projectId
        case customHeadersJSON
        case isEnabled
        case sortOrder
        case refreshIntervalMinutes
        case widgetBarWidthStyle
    }

    public init(
        id: UUID = UUID(),
        name: String,
        provider: ProviderType,
        quotaMode: QuotaMode? = nil,
        customEndpoint: String = "",
        teamOrOrgId: String = "",
        projectId: String = "",
        customHeadersJSON: String = "",
        isEnabled: Bool = true,
        sortOrder: Int = 0,
        refreshIntervalMinutes: Int = AccountConfig.defaultRefreshIntervalMinutes,
        widgetBarWidthStyle: WidgetBarWidthStyle = .fullWidth
    ) {
        self.id = id
        self.name = name
        self.provider = provider
        self.quotaMode = quotaMode ?? provider.defaultQuotaMode
        self.customEndpoint = customEndpoint
        self.teamOrOrgId = teamOrOrgId
        self.projectId = projectId
        self.customHeadersJSON = customHeadersJSON
        self.isEnabled = isEnabled
        self.sortOrder = sortOrder
        self.refreshIntervalMinutes = max(1, refreshIntervalMinutes)
        self.widgetBarWidthStyle = widgetBarWidthStyle
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(UUID.self, forKey: .id)
        name = try container.decode(String.self, forKey: .name)
        provider = try container.decode(ProviderType.self, forKey: .provider)
        quotaMode = try container.decode(QuotaMode.self, forKey: .quotaMode)
        customEndpoint = try container.decodeIfPresent(String.self, forKey: .customEndpoint) ?? ""
        teamOrOrgId = try container.decodeIfPresent(String.self, forKey: .teamOrOrgId) ?? ""
        projectId = try container.decodeIfPresent(String.self, forKey: .projectId) ?? ""
        customHeadersJSON = try container.decodeIfPresent(String.self, forKey: .customHeadersJSON) ?? ""
        isEnabled = try container.decodeIfPresent(Bool.self, forKey: .isEnabled) ?? true
        sortOrder = try container.decodeIfPresent(Int.self, forKey: .sortOrder) ?? 0
        let rawInterval = try container.decodeIfPresent(Int.self, forKey: .refreshIntervalMinutes) ?? Self.defaultRefreshIntervalMinutes
        refreshIntervalMinutes = max(1, rawInterval)
        widgetBarWidthStyle = try container.decodeIfPresent(WidgetBarWidthStyle.self, forKey: .widgetBarWidthStyle) ?? .fullWidth
    }
}

// MARK: - Quota Window & Snapshot

public struct QuotaWindow: Codable, Identifiable, Hashable, Sendable {
    public var id: String { label }
    public var label: String          // e.g. "5小时", "本周", "本月", "余额"
    public var usedPercent: Double?   // 0...100
    public var barPercent: Double?    // 0...100，进度条展示比例（跟随已用/剩余口径）
    public var remainingText: String  // e.g. "剩余 58%", "¥110.00"
    public var detailText: String?    // e.g. "已用 42% · 2h后重置"
    public var resetDate: Date?

    public init(
        label: String,
        usedPercent: Double? = nil,
        barPercent: Double? = nil,
        remainingText: String,
        detailText: String? = nil,
        resetDate: Date? = nil
    ) {
        self.label = label
        self.usedPercent = usedPercent
        self.barPercent = barPercent
        self.remainingText = remainingText
        self.detailText = detailText
        self.resetDate = resetDate
    }

    public var remainingPercent: Double? {
        guard let usedPercent else { return nil }
        return max(0, min(100, 100 - usedPercent))
    }

    public var statusColor: Color {
        guard let usedPercent else { return .blue }
        // 按已用比例连续渐变：0-70% 绿→橙，70-100% 橙→红；剩余越多越绿
        let green = (r: 0.20, g: 0.80, b: 0.35)
        let orange = (r: 1.00, g: 0.58, b: 0.00)
        let red = (r: 1.00, g: 0.27, b: 0.23)
        let clamped = min(max(usedPercent, 0), 100) / 100.0
        let from: (r: Double, g: Double, b: Double)
        let to: (r: Double, g: Double, b: Double)
        let t: Double
        if clamped <= 0.7 {
            from = green
            to = orange
            t = clamped / 0.7
        } else {
            from = orange
            to = red
            t = (clamped - 0.7) / 0.3
        }
        return Color(
            red: from.r + (to.r - from.r) * t,
            green: from.g + (to.g - from.g) * t,
            blue: from.b + (to.b - from.b) * t
        )
    }
}

public enum SnapshotStatus: Codable, Hashable, Sendable {
    case ok
    case error(String)
    case unconfigured
}

public struct QuotaSnapshot: Codable, Identifiable, Hashable, Sendable {
    public var id: UUID { accountId }
    public var accountId: UUID
    public var status: SnapshotStatus
    public var planName: String?
    public var primaryHeadline: String   // e.g. "¥110.00" or "5h 42%"
    public var windows: [QuotaWindow]
    public var updatedAt: Date
    public var rawResponseSnippet: String?

    public init(
        accountId: UUID,
        status: SnapshotStatus,
        planName: String? = nil,
        primaryHeadline: String,
        windows: [QuotaWindow] = [],
        updatedAt: Date = Date(),
        rawResponseSnippet: String? = nil
    ) {
        self.accountId = accountId
        self.status = status
        self.planName = planName
        self.primaryHeadline = primaryHeadline
        self.windows = windows
        self.updatedAt = updatedAt
        self.rawResponseSnippet = rawResponseSnippet
    }

    public var isError: Bool {
        if case .error = status { return true }
        return false
    }

    public var errorMessage: String? {
        if case .error(let msg) = status { return msg }
        return nil
    }
}

// MARK: - Quota Progress Bar

/// 额度进度条：App 界面与小组件共用；填充与边框之间保留固定留白。
public struct QuotaProgressBar: View {
    @Environment(\.widgetRenderingMode) private var renderingMode
    let usedPercent: Double
    let color: Color

    public init(usedPercent: Double, color: Color) {
        self.usedPercent = usedPercent
        self.color = color
    }

    public var body: some View {
        let clamped = min(100, max(0, usedPercent)) / 100.0
        let inset: CGFloat = 1.5
        GeometryReader { geo in
            ZStack(alignment: .leading) {
                Capsule()
                    .fill(Color.primary.opacity(renderingMode == .fullColor ? 0.14 : 0.16))
                    .overlay(
                        Capsule()
                            .strokeBorder(Color.primary.opacity(0.22), lineWidth: 0.5)
                    )
                if clamped > 0 {
                    Capsule()
                        .fill(renderingMode == .fullColor ? color : Color.primary.opacity(0.92))
                        .frame(
                            width: max(3, (geo.size.width - inset * 2) * clamped),
                            height: max(1, 5 - inset * 2)
                        )
                        .padding(.leading, inset)
                }
            }
        }
        .frame(height: 5)
    }
}

// MARK: - Provider Icon View

public struct ProviderIconView: View {
    public let provider: ProviderType
    public var size: CGFloat = 18

    public init(provider: ProviderType, size: CGFloat = 18) {
        self.provider = provider
        self.size = size
    }

    public var body: some View {
        if let cgImage = Self.cachedCGImage(for: provider) {
            Image(cgImage, scale: 3, label: Text(provider.shortName))
                .renderingMode(.template)
                .resizable()
                .aspectRatio(contentMode: .fit)
                .frame(width: size, height: size)
        } else {
            Image(systemName: provider.symbolName)
                .resizable()
                .aspectRatio(contentMode: .fit)
                .frame(width: size * 0.88, height: size * 0.88)
        }
    }

    private static let cacheLock = NSLock()
    private nonisolated(unsafe) static var cgImageCache: [ProviderType: CGImage] = [:]

    public static func cachedCGImage(for provider: ProviderType) -> CGImage? {
        cacheLock.lock()
        defer { cacheLock.unlock() }
        if let cached = cgImageCache[provider] {
            return cached
        }
        guard let svg = provider.svgMarkup,
              let data = svg.data(using: .utf8),
              let sourceImg = NSImage(data: data) else {
            return nil
        }
        let pixelSize = 48
        guard let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: pixelSize,
            pixelsHigh: pixelSize,
            bitsPerSample: 8,
            samplesPerPixel: 4,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: .deviceRGB,
            bytesPerRow: 0,
            bitsPerPixel: 0
        ) else {
            return nil
        }
        rep.size = NSSize(width: 16, height: 16)
        NSGraphicsContext.saveGraphicsState()
        if let ctx = NSGraphicsContext(bitmapImageRep: rep) {
            NSGraphicsContext.current = ctx
            ctx.imageInterpolation = .high
            sourceImg.draw(
                in: NSRect(x: 0, y: 0, width: 16, height: 16),
                from: .zero,
                operation: .sourceOver,
                fraction: 1.0
            )
            ctx.flushGraphics()
        }
        NSGraphicsContext.restoreGraphicsState()
        guard let cgImage = rep.cgImage else {
            return nil
        }
        cgImageCache[provider] = cgImage
        return cgImage
    }

    public static func cachedImage(for provider: ProviderType) -> NSImage? {
        guard let cgImage = cachedCGImage(for: provider) else { return nil }
        let img = NSImage(cgImage: cgImage, size: NSSize(width: 16, height: 16))
        img.isTemplate = true
        return img
    }
}

// MARK: - Color Hex Helper

public extension Color {
    init?(hex: String) {
        var cleaned = hex.trimmingCharacters(in: .whitespacesAndNewlines)
        if cleaned.hasPrefix("#") { cleaned.removeFirst() }
        guard cleaned.count == 6, let value = UInt64(cleaned, radix: 16) else { return nil }
        let r = Double((value >> 16) & 0xFF) / 255.0
        let g = Double((value >> 8) & 0xFF) / 255.0
        let b = Double(value & 0xFF) / 255.0
        self.init(red: r, green: g, blue: b)
    }
}
