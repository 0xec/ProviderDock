import Foundation

public final class QuotaAPIClient: Sendable {
    public static let shared = QuotaAPIClient()

    private let session: URLSession

    private init() {
        let config = URLSessionConfiguration.default
        config.timeoutIntervalForRequest = 15
        config.timeoutIntervalForResource = 20
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        self.session = URLSession(configuration: config)
    }

    // MARK: - Public Fetch

    public func fetchAll(accounts: [AccountConfig]) async -> [UUID: QuotaSnapshot] {
        await withTaskGroup(of: (UUID, QuotaSnapshot).self) { group in
            for account in accounts where account.isEnabled {
                group.addTask {
                    let snapshot = await self.fetchQuota(for: account)
                    return (account.id, snapshot)
                }
            }
            var result: [UUID: QuotaSnapshot] = [:]
            for await (id, snapshot) in group {
                result[id] = snapshot
            }
            return result
        }
    }

    public func fetchQuota(for account: AccountConfig) async -> QuotaSnapshot {
        let token = SharedStore.shared.token(for: account.id)
        if token.isEmpty {
            return QuotaSnapshot(
                accountId: account.id,
                status: .unconfigured,
                primaryHeadline: String(localized: "未配置 Token"),
                windows: []
            )
        }

        if account.provider == .commandCode {
            return await fetchCommandCode(for: account, token: token)
        }

        do {
            let request = try buildRequest(for: account, token: token)
            let (data, response) = try await session.data(for: request)
            let httpResponse = response as? HTTPURLResponse
            let statusCode = httpResponse?.statusCode ?? 0
            let rawSnippet: String? = nil

            guard (200...299).contains(statusCode) else {
                let errDetail = extractErrorMessage(from: data) ?? "HTTP \(statusCode)"
                // StepFun 控制台 Plan 接口只认网页登录的 Oasis-Token，API Key 会 401，给出针对性提示
                let isDashboardEndpoint = request.url?.absoluteString.contains("QueryStepPlanRateLimit") == true
                let headline: String
                if account.provider == .stepfun,
                   isDashboardEndpoint,
                   statusCode == 401 || statusCode == 403 {
                    headline = String(localized: "需网页 Oasis-Token")
                } else {
                    headline = String(localized: "请求失败 (\(statusCode))")
                }
                return QuotaSnapshot(
                    accountId: account.id,
                    status: .error(errDetail),
                    primaryHeadline: headline,
                    windows: [],
                    rawResponseSnippet: rawSnippet
                )
            }

            let json = try JSONSerialization.jsonObject(with: data, options: [])
            return parseResponse(json: json, account: account, rawSnippet: rawSnippet)
        } catch {
            return QuotaSnapshot(
                accountId: account.id,
                status: .error(error.localizedDescription),
                primaryHeadline: String(localized: "连接错误"),
                windows: []
            )
        }
    }

    // MARK: - Request Builder

    private func buildRequest(for account: AccountConfig, token: String) throws -> URLRequest {
        var endpointString = account.customEndpoint.trimmingCharacters(in: .whitespacesAndNewlines)

        if endpointString.isEmpty {
            switch account.provider {
            case .opencode:
                endpointString = ProviderType.opencode.defaultEndpointHint
            case .stepfun:
                // 端点由额度模式与 token 形态共同决定：
                // 余额 → OpenAPI 余额接口；Oasis-Token(JWT) → 控制台 Plan 接口；API Key → OpenAPI Plan 用量接口
                if account.quotaMode == .balance {
                    endpointString = "https://api.stepfun.com/v1/accounts"
                } else if isOasisToken(token) {
                    endpointString = "https://platform.stepfun.com/api/step.openapi.devcenter.Dashboard/QueryStepPlanRateLimit"
                } else {
                    endpointString = "https://api.stepfun.com/step_plan/v1/usage"
                }
            case .deepseek:
                endpointString = ProviderType.deepseek.defaultEndpointHint
            case .commandCode:
                endpointString = ProviderType.commandCode.defaultEndpointHint
            case .grok:
                let teamId = account.teamOrOrgId.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !teamId.isEmpty else {
                    throw NSError(domain: "QuotaAPIClient", code: 400, userInfo: [
                        NSLocalizedDescriptionKey: String(localized: "Grok 需要填写 Team ID")
                    ])
                }
                let encodedTeamId = encodePathSegment(teamId)
                if account.quotaMode == .monthly {
                    endpointString = "https://management-api.x.ai/v1/billing/teams/\(encodedTeamId)/postpaid/invoice/preview"
                } else {
                    endpointString = "https://management-api.x.ai/v1/billing/teams/\(encodedTeamId)/prepaid/balance"
                }
            case .glm:
                if !account.teamOrOrgId.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    endpointString = "https://open.bigmodel.cn/api/monitor/usage/quota/limit?type=2"
                } else {
                    endpointString = "https://open.bigmodel.cn/api/monitor/usage/quota/limit?type=1"
                }
            case .minimax:
                endpointString = ProviderType.minimax.defaultEndpointHint
            case .mimo:
                endpointString = (account.quotaMode == .balance)
                    ? "https://api.xiaomimimo.com/v1/platform/balance"
                    : ProviderType.mimo.defaultEndpointHint
            }
        } else if account.provider == .grok && endpointString.contains("{team_id}") {
            let teamId = account.teamOrOrgId.trimmingCharacters(in: .whitespacesAndNewlines)
            endpointString = endpointString.replacingOccurrences(of: "{team_id}", with: encodePathSegment(teamId))
        }

        guard let url = URL(string: endpointString), isAllowedEndpointURL(url) else {
            throw NSError(domain: "QuotaAPIClient", code: 400, userInfo: [
                NSLocalizedDescriptionKey: String(localized: "无效或不安全的 URL: \(endpointString)")
            ])
        }

        var request = URLRequest(url: url)
        if account.provider == .stepfun && endpointString.contains("QueryStepPlanRateLimit") {
            request.httpMethod = "POST"
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            request.httpBody = Data("{}".utf8)
        } else {
            request.httpMethod = "GET"
        }
        request.setValue("application/json", forHTTPHeaderField: "Accept")

        // Auth Header
        switch account.provider {
        case .glm:
            // Zhipu monitor endpoint expects raw API key without Bearer prefix
            let rawKey = token.lowercased().hasPrefix("bearer ")
                ? String(token.dropFirst(7)).trimmingCharacters(in: .whitespacesAndNewlines)
                : token
            request.setValue(rawKey, forHTTPHeaderField: "Authorization")
            let orgId = account.teamOrOrgId.trimmingCharacters(in: .whitespacesAndNewlines)
            let projId = account.projectId.trimmingCharacters(in: .whitespacesAndNewlines)
            if !orgId.isEmpty {
                request.setValue(orgId, forHTTPHeaderField: "bigmodel-organization")
            }
            if !projId.isEmpty {
                request.setValue(projId, forHTTPHeaderField: "bigmodel-project")
            }
        case .stepfun:
            if endpointString.contains("QueryStepPlanRateLimit") {
                let cookieVal = token.contains("Oasis-Token=") ? token : "Oasis-Token=\(token)"
                request.setValue(cookieVal, forHTTPHeaderField: "Cookie")
            } else {
                setBearerHeader(token, on: &request)
            }
        case .opencode, .deepseek, .commandCode, .grok, .minimax:
            setBearerHeader(token, on: &request)
        case .mimo:
            if token.contains("=") && !token.hasPrefix("tp-") && !token.hasPrefix("sk-") {
                request.setValue(token, forHTTPHeaderField: "Cookie")
            } else {
                setBearerHeader(token, on: &request)
                let rawKey = token.lowercased().hasPrefix("bearer ")
                    ? String(token.dropFirst(7)).trimmingCharacters(in: .whitespacesAndNewlines)
                    : token
                request.setValue(rawKey, forHTTPHeaderField: "api-key")
            }
        }

        // Optional custom headers JSON
        applyCustomHeaders(account.customHeadersJSON, to: &request)

        return request
    }

    // MARK: - Response Parsing

    private func parseResponse(json: Any, account: AccountConfig, rawSnippet: String?) -> QuotaSnapshot {
        switch account.provider {
        case .deepseek:
            return parseDeepSeek(json: json, account: account, rawSnippet: rawSnippet)
        case .glm:
            return parseGLM(json: json, account: account, rawSnippet: rawSnippet)
        case .stepfun:
            return parseStepFun(json: json, account: account, rawSnippet: rawSnippet)
        case .grok:
            return parseGrok(json: json, account: account, rawSnippet: rawSnippet)
        case .opencode:
            return parseWindowedPlan(json: json, account: account, rawSnippet: rawSnippet)
        case .commandCode:
            return parseWindowedPlan(json: json, account: account, rawSnippet: rawSnippet)
        case .minimax:
            let epTrimmed = account.customEndpoint.trimmingCharacters(in: .whitespacesAndNewlines)
            return parseMiniMax(json: json, account: account, rawSnippet: rawSnippet, endpointURL: epTrimmed.isEmpty ? ProviderType.minimax.defaultEndpointHint : epTrimmed)
        case .mimo:
            return parseMiMo(json: json, account: account, rawSnippet: rawSnippet)
        }
    }

    // MARK: 1. DeepSeek (/user/balance)

    private func parseDeepSeek(json: Any, account: AccountConfig, rawSnippet: String?) -> QuotaSnapshot {
        guard let dict = json as? [String: Any] else {
            return errorSnapshot(account, String(localized: "响应格式异常"), rawSnippet)
        }
        let isAvailable = dict["is_available"] as? Bool ?? true
        let infos = dict["balance_infos"] as? [[String: Any]] ?? []

        if infos.isEmpty {
            return QuotaSnapshot(
                accountId: account.id,
                status: .ok,
                planName: isAvailable ? String(localized: "可用") : String(localized: "余额不足"),
                primaryHeadline: isAvailable ? String(localized: "可用") : String(localized: "余额不足"),
                windows: [
                    QuotaWindow(label: String(localized: "余额"), remainingText: isAvailable ? String(localized: "正常") : String(localized: "不足"))
                ],
                rawResponseSnippet: rawSnippet
            )
        }

        let sortedInfos = infos.sorted { a, b in
            let ca = (a["currency"] as? String ?? "").uppercased()
            let cb = (b["currency"] as? String ?? "").uppercased()
            func rank(_ c: String) -> Int {
                if c == "CNY" { return 0 }
                if c == "USD" { return 1 }
                return 2
            }
            let ra = rank(ca), rb = rank(cb)
            return ra != rb ? ra < rb : ca < cb
        }

        var windows: [QuotaWindow] = []
        var headlineParts: [String] = []

        for info in sortedInfos {
            let currency = info["currency"] as? String ?? "CNY"
            let symbol = currency == "USD" ? "$" : (currency == "CNY" ? "¥" : "\(currency) ")
            let total = stringValue(info["total_balance"]) ?? "0.00"
            let granted = stringValue(info["granted_balance"]) ?? "0.00"
            let toppedUp = stringValue(info["topped_up_balance"]) ?? "0.00"

            headlineParts.append("\(symbol)\(total)")
            windows.append(QuotaWindow(
                label: String(localized: "余额 (\(currency))"),
                usedPercent: nil,
                remainingText: "\(symbol)\(total)",
                detailText: String(localized: "充值 \(symbol)\(toppedUp) · 赠送 \(symbol)\(granted)")
            ))
        }

        let headline = headlineParts.joined(separator: " · ")

        return QuotaSnapshot(
            accountId: account.id,
            status: .ok,
            planName: isAvailable ? String(localized: "状态正常") : String(localized: "余额耗尽"),
            primaryHeadline: headline,
            windows: windows,
            rawResponseSnippet: rawSnippet
        )
    }

    // MARK: 2. GLM 智谱 (/api/monitor/usage/quota/limit)

    private func parseGLM(json: Any, account: AccountConfig, rawSnippet: String?) -> QuotaSnapshot {
        guard let dict = json as? [String: Any] else {
            return errorSnapshot(account, String(localized: "响应格式异常"), rawSnippet)
        }
        if let success = dict["success"] as? Bool, !success {
            let msg = dict["msg"] as? String ?? String(localized: "请求失败")
            return errorSnapshot(account, msg, rawSnippet)
        }

        let dataObj = dict["data"] as? [String: Any] ?? dict
        let limits = dataObj["limits"] as? [[String: Any]] ?? []

        var windows: [QuotaWindow] = []
        for item in limits {
            let unit = intValue(item["unit"])
            let typeStr = (item["type"] as? String ?? "").uppercased()
            let percentage = doubleValue(item["percentage"]) ?? computePercent(
                used: doubleValue(item["currentValue"]),
                remaining: doubleValue(item["remaining"]),
                total: doubleValue(item["usage"] ?? item["total"])
            )
            let nextReset = dateFromTimestamp(item["nextResetTime"])

            let label: String
            switch unit {
            case 3: label = "5h"
            case 6: label = String(localized: "本周")
            case 5, 7: label = String(localized: "本月")
            default:
                if typeStr.contains("TIME") {
                    label = windows.isEmpty ? "5h" : String(localized: "本周")
                } else if typeStr.contains("TOKEN") {
                    label = String(localized: "本月")
                } else {
                    label = String(localized: "额度")
                }
            }

            guard let percentage else { continue }
            let clampedPct = min(100.0, max(0.0, percentage))
            let pctInt = safeInt(clampedPct)
            let remPct = max(0, 100 - pctInt)
            let resetStr = nextReset.map { String(localized: " · \(formatCountdown($0))重置") } ?? ""

            windows.append(QuotaWindow(
                label: label,
                usedPercent: clampedPct,
                remainingText: "\(remPct)%",
                detailText: String(localized: "已用 \(pctInt)%\(resetStr)"),
                resetDate: nextReset
            ))
        }

        let filtered = filterWindows(windows, for: account.quotaMode)
        let headline = filtered.first.map { "\($0.label) \($0.remainingText)" } ?? String(localized: "暂无限额数据")
        let levelStr = (dataObj["level"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines)
        let planName = (levelStr?.isEmpty == false) ? "GLM \(levelStr!.capitalized)" : "GLM Coding Plan"

        return QuotaSnapshot(
            accountId: account.id,
            status: .ok,
            planName: planName,
            primaryHeadline: headline,
            windows: filtered,
            rawResponseSnippet: rawSnippet
        )
    }

    // MARK: 3. StepFun 阶跃星辰

    private func parseStepFun(json: Any, account: AccountConfig, rawSnippet: String?) -> QuotaSnapshot {
        guard let dict = json as? [String: Any] else {
            return errorSnapshot(account, String(localized: "响应格式异常"), rawSnippet)
        }

        // OpenAPI Plan 用量接口（GET /step_plan/v1/usage，API Key 调用）
        if dict["schema_version"] != nil, dict["quota"] != nil {
            return parseStepPlanUsage(dict: dict, account: account, rawSnippet: rawSnippet)
        }

        // Step Plan Dashboard (QueryStepPlanRateLimit)
        if dict["five_hour_usage_left_rate"] != nil
            || dict["weekly_usage_left_rate"] != nil
            || dict["plan_credit_rate_limit"] != nil {
            var windows: [QuotaWindow] = []
            let planFamily = intValue(dict["plan_family"])

            if planFamily != 2 {
                if let left5h = doubleValue(dict["five_hour_usage_left_rate"]) {
                    let usedPct = min(100, max(0, (1.0 - left5h) * 100.0))
                    let remPct = max(0, 100 - safeInt(usedPct))
                    let reset = dateFromTimestamp(dict["five_hour_usage_reset_time"])
                    let resetStr = reset.map { String(localized: " · \(formatCountdown($0))重置") } ?? ""
                    windows.append(QuotaWindow(
                        label: "5h",
                        usedPercent: usedPct,
                        remainingText: "\(remPct)%",
                        detailText: String(localized: "已用 \(safeInt(usedPct))%\(resetStr)"),
                        resetDate: reset
                    ))
                }
                if let left7d = doubleValue(dict["weekly_usage_left_rate"]) {
                    let usedPct = min(100, max(0, (1.0 - left7d) * 100.0))
                    let remPct = max(0, 100 - safeInt(usedPct))
                    let reset = dateFromTimestamp(dict["weekly_usage_reset_time"])
                    let resetStr = reset.map { String(localized: " · \(formatCountdown($0))重置") } ?? ""
                    windows.append(QuotaWindow(
                        label: String(localized: "本周"),
                        usedPercent: usedPct,
                        remainingText: "\(remPct)%",
                        detailText: String(localized: "已用 \(safeInt(usedPct))%\(resetStr)"),
                        resetDate: reset
                    ))
                }
            }

            if let creditObj = dict["plan_credit_rate_limit"] as? [String: Any] {
                var leftRate = doubleValue(creditObj["subscription_credit_left_rate"])
                    ?? doubleValue(creditObj["topup_credit_left_rate"])
                if let buckets = creditObj["credit_buckets"] as? [[String: Any]], !buckets.isEmpty {
                    let totalSum = buckets.compactMap { doubleValue($0["credit_total"]) }.reduce(0, +)
                    let residualSum = buckets.compactMap { doubleValue($0["credit_residual"]) }.reduce(0, +)
                    if totalSum > 0 {
                        leftRate = residualSum / totalSum
                    }
                }
                if let leftRate {
                    let usedPct = min(100, max(0, (1.0 - leftRate) * 100.0))
                    let remPct = max(0, 100 - safeInt(usedPct))
                    let reset = dateFromTimestamp(creditObj["subscription_credit_reset_time"])
                    let resetStr = reset.map { String(localized: " · \(formatCountdown($0))重置") } ?? ""
                    windows.append(QuotaWindow(
                        label: String(localized: "本月"),
                        usedPercent: usedPct,
                        remainingText: "\(remPct)%",
                        detailText: String(localized: "已用 \(safeInt(usedPct))%\(resetStr)"),
                        resetDate: reset
                    ))
                }
            }

            let filtered = filterWindows(windows, for: account.quotaMode)
            let headline = filtered.first.map { "\($0.label) \($0.remainingText)" } ?? "Step Plan"
            return QuotaSnapshot(
                accountId: account.id,
                status: .ok,
                planName: "Step Plan",
                primaryHeadline: headline,
                windows: filtered,
                rawResponseSnippet: rawSnippet
            )
        }

        if account.quotaMode == .balance || dict["balance"] != nil || dict["total_cash_balance"] != nil {
            let total = doubleValue(dict["balance"])
                ?? ((doubleValue(dict["total_cash_balance"]) ?? 0) + (doubleValue(dict["total_voucher_balance"]) ?? 0))
            let cash = doubleValue(dict["total_cash_balance"]) ?? 0
            let voucher = doubleValue(dict["total_voucher_balance"]) ?? 0
            let formatted = String(format: "¥%.2f", total)

            return QuotaSnapshot(
                accountId: account.id,
                status: .ok,
                planName: String(localized: "StepFun 账户"),
                primaryHeadline: formatted,
                windows: [
                    QuotaWindow(
                        label: String(localized: "余额"),
                        usedPercent: nil,
                        remainingText: formatted,
                        detailText: String(format: String(localized: "现金 ¥%.2f · 代金券 ¥%.2f"), cash, voucher)
                    )
                ],
                rawResponseSnippet: rawSnippet
            )
        }

        // Step Plan (/step_plan/v1/usage)
        let dataObj = dict["data"] as? [String: Any] ?? dict
        let planName = (dataObj["plan_name"] as? String)
            ?? (dataObj["plan"] as? String)
            ?? "Step Plan"

        let total = doubleValue(dataObj["total_credits"])
            ?? doubleValue(dataObj["total_quota"])
            ?? doubleValue(dataObj["limit"])
        let remaining = doubleValue(dataObj["remaining_credits"])
            ?? doubleValue(dataObj["remaining_quota"])
            ?? doubleValue(dataObj["remaining"])
        let used: Double? = doubleValue(dataObj["used_credits"])
            ?? doubleValue(dataObj["used_quota"])
            ?? doubleValue(dataObj["used"])
            ?? {
                if let total, let remaining {
                    return max(0, total - remaining)
                }
                return nil
            }()

        var usedPct: Double?
        if let rawPct = doubleValue(dataObj["used_percentage"]) ?? doubleValue(dataObj["percentage"]) {
            // Only convert 0..1 fraction for raw API percentage fields (not computePercent which already returns 0..100).
            usedPct = (rawPct > 0.0 && rawPct < 1.0) ? rawPct * 100.0 : rawPct
        } else {
            usedPct = computePercent(used: used, remaining: remaining, total: total)
        }

        let expireDate = dateFromTimestamp(dataObj["expire_at"] ?? dataObj["reset_at"] ?? dataObj["next_reset_time"])
        let remText: String
        if let remaining {
            remText = String(format: "%.0f", remaining)
        } else if let usedPct {
            remText = "\(max(0, 100 - safeInt(usedPct)))%"
        } else {
            remText = String(localized: "正常")
        }

        let detail: String? = {
            var parts: [String] = []
            if let usedPct { parts.append(String(localized: "已用 \(safeInt(usedPct))%")) }
            if let expireDate { parts.append(String(localized: "\(formatCountdown(expireDate))到期")) }
            return parts.isEmpty ? nil : parts.joined(separator: " · ")
        }()

        let window = QuotaWindow(
            label: String(localized: "本月"),
            usedPercent: usedPct,
            remainingText: remText,
            detailText: detail,
            resetDate: expireDate
        )

        return QuotaSnapshot(
            accountId: account.id,
            status: .ok,
            planName: planName,
            primaryHeadline: remText,
            windows: [window],
            rawResponseSnippet: rawSnippet
        )
    }

    /// 解析 OpenAPI Plan 用量接口（GET /step_plan/v1/usage）的响应：
    /// plan.name / quota.windows[]（速率窗口）/ quota.credit_buckets[]（Token 额度桶）
    private func parseStepPlanUsage(dict: [String: Any], account: AccountConfig, rawSnippet: String?) -> QuotaSnapshot {
        guard let quota = dict["quota"] as? [String: Any] else {
            return errorSnapshot(account, String(localized: "响应格式异常"), rawSnippet)
        }
        let planObj = dict["plan"] as? [String: Any]
        let planName = (planObj?["name"] as? String) ?? "Step Plan"

        var windows: [QuotaWindow] = []

        // 速率窗口（5h / 周），字段名尽力兼容
        if let arr = quota["windows"] as? [[String: Any]] {
            for w in arr {
                let rawLabel = (w["type"] as? String) ?? (w["name"] as? String) ?? (w["window"] as? String) ?? ""
                let usedPct = doubleValue(w["used_percent"])
                    ?? doubleValue(w["usedPercent"])
                    ?? doubleValue(w["left_rate"]).map { min(100, max(0, (1 - $0) * 100)) }
                let resetMs = doubleValue(w["resets_at_ms"]) ?? doubleValue(w["reset_at_ms"])
                let reset = (resetMs ?? 0) > 0 ? Date(timeIntervalSince1970: resetMs! / 1000) : nil
                let resetStr = reset.map { String(localized: " · \(formatCountdown($0))重置") } ?? ""
                let pctInt = safeInt(usedPct ?? 0)
                let remPct = max(0, 100 - pctInt)
                windows.append(QuotaWindow(
                    label: normalizeWindowLabel(rawLabel),
                    usedPercent: usedPct,
                    remainingText: "\(remPct)%",
                    detailText: String(localized: "已用 \(pctInt)%\(resetStr)"),
                    resetDate: reset
                ))
            }
        }

        // 额度桶（Token Plan）：合计所有桶的 total / remaining
        if let buckets = quota["credit_buckets"] as? [[String: Any]], !buckets.isEmpty {
            let total = buckets.compactMap { doubleValue($0["total"]) }.reduce(0, +)
            let remaining = buckets.compactMap { doubleValue($0["remaining"]) }.reduce(0, +)
            var usedPct = doubleValue(quota["used_percent"])
            if total > 0 {
                usedPct = min(100, max(0, (1 - remaining / total) * 100))
            }
            let remPct = usedPct.map { max(0, 100 - safeInt($0)) }
            // 重置时间取最早的桶
            let resetMs = buckets.compactMap { doubleValue($0["resets_at_ms"]) }.filter { $0 > 0 }.min()
            let reset = resetMs.map { Date(timeIntervalSince1970: $0 / 1000) }
            windows.append(QuotaWindow(
                label: String(localized: "本月"),
                usedPercent: usedPct,
                remainingText: remPct.map { "\($0)%" } ?? (remaining > 0 ? "\(formatCompactNumber(remaining)) cr" : "0"),
                detailText: String(localized: "余 \(formatCompactNumber(remaining))/\(formatCompactNumber(total))"),
                resetDate: reset
            ))
        }

        if windows.isEmpty {
            let state = (quota["state"] as? String) ?? "unknown"
            let headline: String = state == "known"
                ? String(localized: "暂无用量数据")
                : String(localized: "状态: \(state)")
            return QuotaSnapshot(
                accountId: account.id,
                status: .ok,
                planName: planName,
                primaryHeadline: headline,
                windows: [],
                rawResponseSnippet: rawSnippet
            )
        }

        let filtered = filterWindows(windows, for: account.quotaMode)
        let headline = filtered.first.map { "\($0.label) \($0.remainingText)" } ?? "Step Plan"
        return QuotaSnapshot(
            accountId: account.id,
            status: .ok,
            planName: planName,
            primaryHeadline: headline,
            windows: filtered,
            rawResponseSnippet: rawSnippet
        )
    }

    // MARK: 4. Grok (xAI Management API)

    private func parseGrok(json: Any, account: AccountConfig, rawSnippet: String?) -> QuotaSnapshot {
        guard let dict = json as? [String: Any] else {
            return errorSnapshot(account, String(localized: "响应格式异常"), rawSnippet)
        }

        // xAI postpaid/invoice/preview returns {"coreInvoice": {...}, "effectiveSpendingLimit": {"val": "20000"}}
        if let coreInvoice = dict["coreInvoice"] as? [String: Any] {
            let totalCents = nestedVal(coreInvoice["totalWithCorr"])
                ?? nestedVal(coreInvoice["amountAfterVat"])
                ?? nestedVal(coreInvoice["amountBeforeVat"])
                ?? 0
            let limitCents = nestedVal(dict["effectiveSpendingLimit"])
            let spentDollars = totalCents / 100.0
            let spentFormatted = String(format: "$%.2f", spentDollars)

            var usedPct: Double?
            var detail = "Team: \(account.teamOrOrgId)"
            var remText = spentFormatted
            if let limitCents, limitCents > 0 {
                let limitDollars = limitCents / 100.0
                usedPct = min(100, max(0, (spentDollars / limitDollars) * 100.0))
                let remDollars = max(0, limitDollars - spentDollars)
                remText = String(format: "$%.2f", remDollars)
                detail = String(format: String(localized: "已用 $%.2f / 上限 $%.2f"), spentDollars, limitDollars)
            }

            return QuotaSnapshot(
                accountId: account.id,
                status: .ok,
                planName: "xAI Postpaid",
                primaryHeadline: remText,
                windows: [
                    QuotaWindow(
                        label: String(localized: "本月账单"),
                        usedPercent: usedPct,
                        remainingText: remText,
                        detailText: detail
                    )
                ],
                rawResponseSnippet: rawSnippet
            )
        }

        // xAI prepaid/balance often returns {"total": {"val": "-1234"}} (in cents) or {"balance": ...}
        var amountDollars: Double?
        if let totalDict = dict["total"] as? [String: Any],
           let val = doubleValue(totalDict["val"]) {
            // xAI Management API stores prepaid credit as negative cents (debt as positive cents)
            let rawDollars = -val / 100.0
            amountDollars = abs(rawDollars) < 0.005 ? 0.0 : rawDollars
        } else if let cents = doubleValue(dict["amount_cents"] ?? dict["balance_cents"]) {
            amountDollars = cents / 100.0
        } else if let direct = doubleValue(dict["balance"] ?? dict["total_balance"] ?? dict["remaining"]) {
            amountDollars = direct
        }

        if let dollars = amountDollars {
            let formatted = dollars < 0 ? String(format: "-$%.2f", abs(dollars)) : String(format: "$%.2f", dollars)
            return QuotaSnapshot(
                accountId: account.id,
                status: .ok,
                planName: "xAI Prepaid",
                primaryHeadline: formatted,
                windows: [
                    QuotaWindow(
                        label: account.quotaMode == .monthly ? String(localized: "本月账单") : String(localized: "余额"),
                        usedPercent: nil,
                        remainingText: formatted,
                        detailText: "Team: \(account.teamOrOrgId)"
                    )
                ],
                rawResponseSnippet: rawSnippet
            )
        }

        return parseWindowedPlan(json: json, account: account, rawSnippet: rawSnippet)
    }

    // MARK: 5. OpenCode / Command Code / Generic Multi-Window Plan

    private func parseWindowedPlan(json: Any, account: AccountConfig, rawSnippet: String?) -> QuotaSnapshot {
        guard let root = json as? [String: Any] else {
            return errorSnapshot(account, String(localized: "响应格式异常"), rawSnippet)
        }

        let dataObj = (root["data"] as? [String: Any])
            ?? (root["usage"] as? [String: Any])
            ?? root

        var windows: [QuotaWindow] = []

        // Check known window keys for 5h / weekly / monthly
        let fiveHourKeys = ["rolling", "fiveHour", "five_hour", "5h", "rolling5h", "rolling_5h", "hour5", "short_term"]
        let weeklyKeys = ["weekly", "week", "7d", "rolling_weekly"]
        let monthlyKeys = ["monthly", "month", "30d", "billing_cycle"]

        if let w = extractWindow(from: dataObj, keys: fiveHourKeys, label: "5h") {
            windows.append(w)
        }
        if let w = extractWindow(from: dataObj, keys: weeklyKeys, label: String(localized: "本周")) {
            windows.append(w)
        }
        if let w = extractWindow(from: dataObj, keys: monthlyKeys, label: String(localized: "本月")) {
            windows.append(w)
        }

        // Also check array-based windows: limits / windows / quotas
        let arrayKeys = ["limits", "windows", "quotas", "items"]
        if windows.isEmpty {
            for aKey in arrayKeys {
                if let arr = dataObj[aKey] as? [[String: Any]] {
                    for item in arr {
                        let rawLabel = (item["window"] as? String)
                            ?? (item["period"] as? String)
                            ?? (item["name"] as? String)
                            ?? (item["type"] as? String)
                            ?? ""
                        let label = normalizeWindowLabel(rawLabel)
                        if let w = parseWindowObject(item, label: label) {
                            windows.append(w)
                        }
                    }
                    break
                }
            }
        }

        // Fallback: check balance / credits at root
        if windows.isEmpty {
            if let balance = doubleValue(dataObj["balance"] ?? dataObj["credits"] ?? dataObj["remaining_credits"]) {
                let formatted = String(format: "$%.2f", balance)
                windows.append(QuotaWindow(label: String(localized: "余额"), remainingText: formatted))
            } else if let w = parseWindowObject(dataObj, label: account.quotaMode == .monthly ? String(localized: "本月") : String(localized: "额度")) {
                windows.append(w)
            }
        }

        let filtered = filterWindows(windows, for: account.quotaMode)
        let planName = (dataObj["plan"] as? String)
            ?? (dataObj["tier"] as? String)
            ?? (dataObj["plan_name"] as? String)
            ?? account.provider.shortName

        let headline = filtered.first.map { "\($0.label) \($0.remainingText)" } ?? String(localized: "已连接")

        return QuotaSnapshot(
            accountId: account.id,
            status: .ok,
            planName: planName,
            primaryHeadline: headline,
            windows: filtered,
            rawResponseSnippet: rawSnippet
        )
    }

    // MARK: - Helpers

    private func extractWindow(from dict: [String: Any], keys: [String], label: String) -> QuotaWindow? {
        for key in keys {
            if let sub = dict[key] as? [String: Any] {
                return parseWindowObject(sub, label: label)
            }
        }
        return nil
    }

    private func parseWindowObject(_ obj: [String: Any], label: String) -> QuotaWindow? {
        let total = doubleValue(obj["limit"] ?? obj["total"] ?? obj["max"] ?? obj["quota"] ?? obj["cap"])
        let used = doubleValue(obj["used"] ?? obj["usage"] ?? obj["consumed"])
        let remaining = doubleValue(obj["remaining"] ?? obj["left"] ?? obj["available"])

        var pct = doubleValue(obj["percentage"] ?? obj["usedPercent"] ?? obj["used_percent"] ?? obj["percent"] ?? obj["usagePercent"])
        if pct == nil {
            if let fraction = doubleValue(obj["rate"] ?? obj["ratio"] ?? obj["fraction"]) {
                pct = fraction <= 1.0 ? fraction * 100.0 : fraction
            } else {
                pct = computePercent(used: used, remaining: remaining, total: total)
            }
        }

        if let p = pct {
            pct = min(100.0, max(0.0, p))
        }

        guard pct != nil || remaining != nil || used != nil else { return nil }

        let resetDate = dateFromTimestamp(obj["resetsAt"] ?? obj["resetAt"] ?? obj["reset_at"] ?? obj["nextResetTime"] ?? obj["resets_at"] ?? obj["next_reset_time"])
        let remText: String
        if let pct {
            let rem = min(100, max(0, 100 - safeInt(pct)))
            remText = "\(rem)%"
        } else if let remaining {
            remText = String(format: "%.2f", remaining)
        } else {
            remText = String(localized: "正常")
        }

        var details: [String] = []
        if let pct {
            details.append(String(localized: "已用 \(safeInt(pct))%"))
        }
        if let resetDate {
            details.append(String(localized: "\(formatCountdown(resetDate))重置"))
        }

        return QuotaWindow(
            label: label,
            usedPercent: pct,
            remainingText: remText,
            detailText: details.isEmpty ? nil : details.joined(separator: " · "),
            resetDate: resetDate
        )
    }

    private func filterWindows(_ windows: [QuotaWindow], for mode: QuotaMode) -> [QuotaWindow] {
        switch mode {
        case .fiveHourWeeklyMonthly:
            return windows
        case .weeklyMonthly:
            let filtered = windows.filter { !$0.label.contains("5小时") && !$0.label.lowercased().contains("5h") }
            return filtered.isEmpty ? windows : filtered
        case .monthly:
            let filtered = windows.filter { $0.label.contains("月") || $0.label.lowercased().contains("month") }
            return filtered.isEmpty ? windows : filtered
        case .balance:
            let filtered = windows.filter { $0.label.contains("余额") || $0.label.lowercased().contains("balance") }
            return filtered.isEmpty ? windows : filtered
        }
    }

    private func normalizeWindowLabel(_ raw: String) -> String {
        let lower = raw.lowercased()
        if lower.contains("5h") || lower.contains("5_hour") || lower.contains("five") {
            return "5h"
        }
        if lower.contains("week") || lower.contains("7d") {
            return String(localized: "本周")
        }
        if lower.contains("month") || lower.contains("30d") {
            return String(localized: "本月")
        }
        if lower.contains("balance") || lower.contains("credit") {
            return String(localized: "余额")
        }
        return raw.isEmpty ? String(localized: "额度") : raw
    }

    private func computePercent(used: Double?, remaining: Double?, total: Double?) -> Double? {
        if let total, total > 0 {
            if let used {
                return min(100, max(0, (used / total) * 100.0))
            }
            if let remaining {
                return min(100, max(0, ((total - remaining) / total) * 100.0))
            }
        }
        return nil
    }

    private func encodePathSegment(_ raw: String) -> String {
        var allowed = CharacterSet.alphanumerics
        allowed.insert(charactersIn: "-._~")
        return raw.addingPercentEncoding(withAllowedCharacters: allowed) ?? ""
    }

    private func isAllowedEndpointURL(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased(), let host = url.host?.lowercased() else {
            return false
        }
        if url.user != nil || url.password != nil {
            return false
        }
        if scheme == "https" {
            return true
        }
        return scheme == "http" && (host == "127.0.0.1" || host == "localhost" || host == "::1")
    }

    private func safeInt(_ value: Double) -> Int {
        guard value.isFinite else { return 0 }
        let rounded = value.rounded()
        if rounded >= Double(Int.max) { return Int.max }
        if rounded <= Double(Int.min) { return Int.min }
        return Int(rounded)
    }

    private func doubleValue(_ any: Any?) -> Double? {
        if let d = any as? Double { return d.isFinite ? d : nil }
        if let i = any as? Int { return Double(i) }
        if let s = any as? String, let d = Double(s.trimmingCharacters(in: .whitespacesAndNewlines)), d.isFinite {
            return d
        }
        return nil
    }

    private func intValue(_ any: Any?) -> Int? {
        if let i = any as? Int { return i }
        if let d = any as? Double, d.isFinite { return safeInt(d) }
        if let s = any as? String { return Int(s) }
        return nil
    }

    private func stringValue(_ any: Any?) -> String? {
        if let s = any as? String { return s }
        if let d = any as? Double { return String(format: "%.2f", d) }
        if let i = any as? Int { return "\(i)" }
        return nil
    }

    private func dateFromTimestamp(_ any: Any?) -> Date? {
        if let num = doubleValue(any), num > 0 {
            // Milliseconds vs seconds
            let seconds = num > 1_000_000_000_000 ? num / 1000.0 : num
            return Date(timeIntervalSince1970: seconds)
        }
        if let str = any as? String, !str.isEmpty {
            let iso = ISO8601DateFormatter()
            iso.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
            if let d = iso.date(from: str) { return d }
            iso.formatOptions = [.withInternetDateTime]
            if let d = iso.date(from: str) { return d }
            let df = DateFormatter()
            df.locale = Locale(identifier: "en_US_POSIX")
            df.dateFormat = "yyyy-MM-dd HH:mm:ss"
            return df.date(from: str)
        }
        return nil
    }

    private func formatCountdown(_ date: Date) -> String {
        let diff = safeInt(date.timeIntervalSinceNow)
        if diff <= 0 { return String(localized: "即将") }
        let hours = diff / 3600
        let mins = (diff % 3600) / 60
        if hours >= 24 {
            let days = hours / 24
            let remHours = hours % 24
            return remHours > 0 ? String(localized: "\(days)天\(remHours)h") : String(localized: "\(days)天")
        }
        if hours > 0 {
            return "\(hours)h\(mins)m"
        }
        return "\(max(1, mins))m"
    }

    private func extractErrorMessage(from data: Data) -> String? {
        guard let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return nil }
        if let msg = obj["message"] as? String { return msg }
        if let msg = obj["msg"] as? String { return msg }
        if let err = obj["error"] as? [String: Any], let msg = err["message"] as? String { return msg }
        if let err = obj["error"] as? String { return err }
        return nil
    }

    // MARK: 6. Command Code (/alpha/billing/credits + /alpha/billing/subscriptions)

    private func fetchCommandCode(for account: AccountConfig, token: String) async -> QuotaSnapshot {
        let custom = account.customEndpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        let creditsURLString: String
        let baseRoot: String

        if custom.isEmpty {
            baseRoot = "https://api.commandcode.ai"
            creditsURLString = "\(baseRoot)/alpha/billing/credits"
        } else if custom.hasSuffix("/alpha/billing/credits") {
            baseRoot = String(custom.dropLast("/alpha/billing/credits".count))
            creditsURLString = custom
        } else if custom.hasSuffix("/internal/billing/credits") {
            baseRoot = String(custom.dropLast("/internal/billing/credits".count))
            creditsURLString = custom
        } else if let url = URL(string: custom), url.path.isEmpty || url.path == "/" {
            baseRoot = custom.hasSuffix("/") ? String(custom.dropLast()) : custom
            creditsURLString = "\(baseRoot)/alpha/billing/credits"
        } else {
            baseRoot = ""
            creditsURLString = custom
        }

        guard let creditsURL = URL(string: creditsURLString), isAllowedEndpointURL(creditsURL) else {
            return errorSnapshot(account, String(localized: "无效的 URL: \(creditsURLString)"), nil)
        }

        let creditsReq = makeCommandCodeRequest(url: creditsURL, token: token, customHeadersJSON: account.customHeadersJSON)

        do {
            async let subResult: [String: Any]? = baseRoot.isEmpty
                ? nil
                : fetchOptionalJSON(
                    urlString: "\(baseRoot)/alpha/billing/subscriptions",
                    token: token,
                    customHeadersJSON: account.customHeadersJSON
                )
            async let usageResult: [String: Any]? = baseRoot.isEmpty
                ? nil
                : fetchOptionalJSON(
                    urlString: "\(baseRoot)/alpha/usage/summary",
                    token: token,
                    customHeadersJSON: account.customHeadersJSON
                )

            let (data, response) = try await session.data(for: creditsReq)
            let statusCode = (response as? HTTPURLResponse)?.statusCode ?? 0
            let rawSnippet: String? = nil

            guard (200...299).contains(statusCode) else {
                let errDetail = extractErrorMessage(from: data) ?? "HTTP \(statusCode)"
                return QuotaSnapshot(
                    accountId: account.id,
                    status: .error(errDetail),
                    primaryHeadline: String(localized: "请求失败 (\(statusCode))"),
                    windows: [],
                    rawResponseSnippet: rawSnippet
                )
            }

            let json = try JSONSerialization.jsonObject(with: data, options: [])
            let subDict = await subResult
            let usageDict = await usageResult

            return parseCommandCode(
                creditsJSON: json,
                subscriptionDict: subDict,
                usageDict: usageDict,
                account: account,
                rawSnippet: rawSnippet
            )
        } catch {
            return QuotaSnapshot(
                accountId: account.id,
                status: .error(error.localizedDescription),
                primaryHeadline: String(localized: "连接错误"),
                windows: []
            )
        }
    }

    private func makeCommandCodeRequest(url: URL, token: String, customHeadersJSON: String) -> URLRequest {
        var request = URLRequest(url: url)
        request.httpMethod = "GET"
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.setValue("1.44.0", forHTTPHeaderField: "x-command-code-version")
        request.setValue("production", forHTTPHeaderField: "x-cli-environment")
        setBearerHeader(token, on: &request)
        applyCustomHeaders(customHeadersJSON, to: &request)
        return request
    }

    private func fetchOptionalJSON(urlString: String, token: String, customHeadersJSON: String) async -> [String: Any]? {
        guard let url = URL(string: urlString), isAllowedEndpointURL(url) else { return nil }
        let req = makeCommandCodeRequest(url: url, token: token, customHeadersJSON: customHeadersJSON)
        guard let (data, response) = try? await session.data(for: req),
              let http = response as? HTTPURLResponse,
              (200...299).contains(http.statusCode),
              let dict = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return nil
        }
        return dict
    }

    private func parseCommandCode(
        creditsJSON: Any,
        subscriptionDict: [String: Any]?,
        usageDict: [String: Any]?,
        account: AccountConfig,
        rawSnippet: String?
    ) -> QuotaSnapshot {
        guard let root = creditsJSON as? [String: Any] else {
            return errorSnapshot(account, String(localized: "响应格式异常"), rawSnippet)
        }

        // Fallback if user pointed customEndpoint at a generic windowed usage endpoint
        if root["credits"] == nil && root["windowLimits"] == nil {
            return parseWindowedPlan(json: creditsJSON, account: account, rawSnippet: rawSnippet)
        }

        let creditsData = root["credits"] as? [String: Any] ?? [:]
        let windowLimits = root["windowLimits"] as? [String: Any] ?? [:]
        let subData = (subscriptionDict?["data"] as? [String: Any]) ?? subscriptionDict

        let planId = (subData?["planId"] as? String) ?? (creditsData["planId"] as? String) ?? ""
        let planDisplayName = commandCodePlanName(planId)
        let periodEnd = dateFromTimestamp(subData?["currentPeriodEnd"])

        var windows: [QuotaWindow] = []

        if let fiveHour = windowLimits["fiveHour"] as? [String: Any],
           let w = parseCommandCodeWindow(fiveHour, label: "5h") {
            windows.append(w)
        }

        if let weekly = windowLimits["weekly"] as? [String: Any],
           let w = parseCommandCodeWindow(weekly, label: String(localized: "本周")) {
            windows.append(w)
        }

        let monthlyRem = doubleValue(creditsData["monthlyCredits"])
        let purchasedRem = doubleValue(creditsData["purchasedCredits"]) ?? 0
        let freeRem = doubleValue(creditsData["freeCredits"]) ?? 0
        let totalRem = (monthlyRem ?? 0) + purchasedRem + freeRem

        if let monthlyRem {
            let usageMonthlyUsed = doubleValue(usageDict?["totalMonthlyCredits"] ?? usageDict?["totalCredits"])
            let granted = doubleValue(creditsData["monthlyCreditsGranted"])
                ?? commandCodeMonthlyPool(planId)
                ?? (usageMonthlyUsed.map { monthlyRem + $0 })

            var usedPct: Double?
            var detailParts: [String] = []

            if let granted, granted > 0 {
                let pct = min(100, max(0, ((granted - monthlyRem) / granted) * 100.0))
                usedPct = pct
                detailParts.append(String(localized: "已用 \(safeInt(pct))%"))
                detailParts.append(String(localized: "余 \(formatCreditAmount(monthlyRem))/\(formatCreditAmount(granted))"))
            } else {
                detailParts.append(String(localized: "周期余 \(formatCreditAmount(monthlyRem)) cr"))
            }

            if let periodEnd {
                detailParts.append(String(localized: "\(formatCountdown(periodEnd))重置"))
            }

            let remText: String
            if let usedPct {
                remText = "\(max(0, 100 - safeInt(usedPct)))%"
            } else {
                remText = "\(formatCreditAmount(monthlyRem)) cr"
            }

            windows.append(QuotaWindow(
                label: String(localized: "本月"),
                usedPercent: usedPct,
                remainingText: remText,
                detailText: detailParts.joined(separator: " · "),
                resetDate: periodEnd
            ))
        }

        if account.quotaMode == .balance || windows.isEmpty {
            let extra = purchasedRem + freeRem
            let detail = extra > 0
                ? String(localized: "月度 \(formatCreditAmount(monthlyRem ?? 0)) · 额外 \(formatCreditAmount(extra))")
                : String(localized: "月度 \(formatCreditAmount(monthlyRem ?? 0)) cr")
            windows.append(QuotaWindow(
                label: String(localized: "余额"),
                usedPercent: nil,
                remainingText: "\(formatCreditAmount(totalRem)) cr",
                detailText: detail,
                resetDate: periodEnd
            ))
        }

        let filtered = filterWindows(windows, for: account.quotaMode)
        let headline = filtered.first.map { "\($0.label) \($0.remainingText)" } ?? "\(formatCreditAmount(totalRem)) cr"

        return QuotaSnapshot(
            accountId: account.id,
            status: .ok,
            planName: planDisplayName.isEmpty ? "Command Code" : "Command Code \(planDisplayName)",
            primaryHeadline: headline,
            windows: filtered,
            rawResponseSnippet: rawSnippet
        )
    }

    private func parseCommandCodeWindow(_ obj: [String: Any], label: String) -> QuotaWindow? {
        let used = doubleValue(obj["used"]) ?? 0
        let cap = doubleValue(obj["cap"]) ?? 0
        let exceeded = obj["exceeded"] as? Bool ?? false
        let resetDate = dateFromTimestamp(obj["resetAt"])

        guard cap > 0 || used > 0 || exceeded else { return nil }

        let pct = cap > 0 ? min(100, max(0, (used / cap) * 100.0)) : (exceeded ? 100.0 : 0.0)
        let remPct = max(0, 100 - safeInt(pct))

        var details: [String] = []
        if cap > 0 {
            details.append("\(formatCreditAmount(used))/\(formatCreditAmount(cap)) cr")
        } else {
            details.append(String(localized: "已用 \(formatCreditAmount(used)) cr"))
        }
        if let resetDate {
            details.append(String(localized: "\(formatCountdown(resetDate))重置"))
        }

        return QuotaWindow(
            label: label,
            usedPercent: pct,
            remainingText: "\(remPct)%",
            detailText: details.joined(separator: " · "),
            resetDate: resetDate
        )
    }

    private func commandCodePlanName(_ planId: String) -> String {
        let norm = planId.lowercased().replacingOccurrences(of: "_", with: "-")
        if norm.isEmpty { return "" }
        if norm.hasPrefix("individual-goat") { return "GOAT" }
        if norm.hasPrefix("individual-go") { return "Go" }
        if norm.hasPrefix("individual-pro") { return "Pro" }
        if norm.hasPrefix("individual-provider") { return "Provider" }
        if norm.hasPrefix("individual-max") { return "Max" }
        if norm.hasPrefix("individual-ultra") { return "Ultra" }
        if norm.hasPrefix("teams-pro") { return "Teams Pro" }
        return planId
    }

    private func commandCodeMonthlyPool(_ planId: String) -> Double? {
        let norm = planId.lowercased().replacingOccurrences(of: "_", with: "-")
        if norm.hasPrefix("individual-pro-v1") { return 80 }
        if norm.hasPrefix("individual-pro") { return 30 }
        if norm.hasPrefix("individual-goat") { return 70 }
        if norm.hasPrefix("individual-go") { return 10 }
        if norm.hasPrefix("individual-provider") { return 15 }
        if norm.hasPrefix("individual-max") { return 150 }
        if norm.hasPrefix("individual-ultra") { return 300 }
        if norm.hasPrefix("teams-pro") { return 40 }
        return nil
    }

    private func formatCreditAmount(_ val: Double) -> String {
        if val.rounded() == val {
            return String(format: "%.0f", val)
        }
        return abs(val) >= 0.01 ? String(format: "%.2f", val) : String(format: "%.3f", val)
    }

    private func setBearerHeader(_ token: String, on request: inout URLRequest) {
        if token.lowercased().hasPrefix("bearer ") {
            request.setValue(token, forHTTPHeaderField: "Authorization")
        } else {
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
    }

    private func applyCustomHeaders(_ headersRaw: String, to request: inout URLRequest) {
        let trimmed = headersRaw.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty,
           let hData = trimmed.data(using: .utf8),
           let hDict = try? JSONSerialization.jsonObject(with: hData) as? [String: String] {
            for (k, v) in hDict {
                request.setValue(v, forHTTPHeaderField: k)
            }
        }
    }

    /// Oasis-Token 是三段式 JWT（eyJ 开头），或带 `Oasis-Token=...` 前缀的 Cookie
    private func isOasisToken(_ token: String) -> Bool {
        let trimmed = token.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.contains("Oasis-Token=") {
            return true
        }
        return trimmed.hasPrefix("eyJ") && trimmed.split(separator: ".").count == 3
    }

    private func nestedVal(_ any: Any?) -> Double? {
        if let dict = any as? [String: Any] {
            return doubleValue(dict["val"])
        }
        return doubleValue(any)
    }

    // MARK: 7. MiniMax Coding / Token Plan

    private func parseMiniMax(json: Any, account: AccountConfig, rawSnippet: String?, endpointURL: String) -> QuotaSnapshot {
        guard let root = json as? [String: Any] else {
            return errorSnapshot(account, String(localized: "响应格式异常"), rawSnippet)
        }

        if let baseResp = root["base_resp"] as? [String: Any],
           let code = intValue(baseResp["status_code"]), code != 0 {
            let msg = (baseResp["status_msg"] as? String) ?? String(localized: "MiniMax 错误 (\(code))")
            return errorSnapshot(account, msg, rawSnippet)
        }

        let models = root["model_remains"] as? [[String: Any]] ?? []
        let codingModels = models.filter { item in
            let name = (item["model_name"] as? String ?? "").lowercased()
            return name.hasPrefix("minimax-m") || name == "general"
        }

        let selected = codingModels.first { ($0["model_name"] as? String ?? "").lowercased() == "general" }
            ?? codingModels.first { ($0["model_name"] as? String ?? "").lowercased().hasPrefix("minimax-m") }
            ?? models.first {
                let n = ($0["model_name"] as? String ?? "").lowercased()
                return !n.isEmpty && n != "video" && n != "speech" && n != "music" && n != "image"
            }
            ?? models.first

        guard let model = selected else {
            return parseWindowedPlan(json: json, account: account, rawSnippet: rawSnippet)
        }

        let isChina = endpointURL.lowercased().contains("minimaxi.com") || endpointURL.lowercased().contains("minimax.cn")
        var windows: [QuotaWindow] = []

        if let w5h = parseMiniMaxWindow(
            model: model,
            label: "5h",
            totalKey: "current_interval_total_count",
            countKey: "current_interval_usage_count",
            remainsPercentKey: "current_interval_remaining_percent",
            usedPercentKey: "current_interval_used_percent",
            remainsTimeKey: "remains_time",
            endTimeKey: "end_time",
            isChinaCountsUsed: isChina
        ) {
            windows.append(w5h)
        }

        if let w7d = parseMiniMaxWindow(
            model: model,
            label: String(localized: "本周"),
            totalKey: "current_weekly_total_count",
            countKey: "current_weekly_usage_count",
            remainsPercentKey: "current_weekly_remaining_percent",
            usedPercentKey: "current_weekly_used_percent",
            remainsTimeKey: "weekly_remains_time",
            endTimeKey: "weekly_end_time",
            isChinaCountsUsed: isChina
        ) {
            windows.append(w7d)
        }

        let filtered = filterWindows(windows, for: account.quotaMode)
        let headline = filtered.first.map { "\($0.label) \($0.remainingText)" } ?? "MiniMax"

        return QuotaSnapshot(
            accountId: account.id,
            status: .ok,
            planName: "MiniMax Token Plan",
            primaryHeadline: headline,
            windows: filtered,
            rawResponseSnippet: rawSnippet
        )
    }

    private func parseMiniMaxWindow(
        model: [String: Any],
        label: String,
        totalKey: String,
        countKey: String,
        remainsPercentKey: String,
        usedPercentKey: String,
        remainsTimeKey: String,
        endTimeKey: String,
        isChinaCountsUsed: Bool
    ) -> QuotaWindow? {
        var usedPct: Double?
        var detailParts: [String] = []

        if let total = doubleValue(model[totalKey]), total > 0,
           let rawCount = doubleValue(model[countKey]) {
            let used = isChinaCountsUsed ? max(0, rawCount) : max(0, total - min(total, rawCount))
            usedPct = min(100, max(0, (used / total) * 100.0))
            detailParts.append("\(safeInt(used))/\(safeInt(total))")
        } else if let remPct = percentValue(model[remainsPercentKey]) {
            usedPct = min(100, max(0, 100.0 - remPct))
        } else if let usedP = percentValue(model[usedPercentKey]) {
            usedPct = min(100, max(0, usedP))
        }

        guard let usedPct else { return nil }

        var resetDate = dateFromTimestamp(model[endTimeKey])
        if resetDate == nil, let remainsMs = doubleValue(model[remainsTimeKey]), remainsMs > 0 {
            resetDate = Date().addingTimeInterval(remainsMs / 1000.0)
        }

        let remPct = max(0, 100 - safeInt(usedPct))
        if detailParts.isEmpty {
            detailParts.append(String(localized: "已用 \(safeInt(usedPct))%"))
        }
        if let resetDate {
            detailParts.append(String(localized: "\(formatCountdown(resetDate))重置"))
        }

        return QuotaWindow(
            label: label,
            usedPercent: usedPct,
            remainingText: "\(remPct)%",
            detailText: detailParts.joined(separator: " · "),
            resetDate: resetDate
        )
    }

    // MARK: 8. 小米 MiMo (Token Plan / Balance)

    private func parseMiMo(json: Any, account: AccountConfig, rawSnippet: String?) -> QuotaSnapshot {
        guard let root = json as? [String: Any] else {
            return errorSnapshot(account, String(localized: "响应格式异常"), rawSnippet)
        }

        let dataObj = (root["data"] as? [String: Any]) ?? root
        let planCode = (dataObj["plan_code"] as? String) ?? (dataObj["planCode"] as? String)
        let periodObj = dataObj["period"] as? [String: Any]
        let resetDate = dateFromTimestamp(periodObj?["end_at"] ?? dataObj["end_at"])

        if let quotaObj = dataObj["quota"] as? [String: Any] {
            let total = doubleValue(quotaObj["total_credits"])
            let used = doubleValue(quotaObj["used_credits"])
            let remaining: Double? = doubleValue(quotaObj["remaining_credits"])
                ?? {
                    if let total, let used {
                        return max(0, total - used)
                    }
                    return nil
                }()

            let usedPct = computePercent(used: used, remaining: remaining, total: total)
            let remText: String
            if let usedPct {
                remText = "\(max(0, 100 - safeInt(usedPct)))%"
            } else if let remaining {
                remText = "\(formatCompactNumber(remaining))"
            } else {
                remText = String(localized: "正常")
            }

            var details: [String] = []
            if let remaining, let total {
                details.append(String(localized: "余 \(formatCompactNumber(remaining))/\(formatCompactNumber(total))"))
            }
            if let resetDate {
                details.append(String(localized: "\(formatCountdown(resetDate))重置"))
            }

            let planTitle = planCode.map { "MiMo \($0.capitalized)" } ?? String(localized: "小米 MiMo Token Plan")
            return QuotaSnapshot(
                accountId: account.id,
                status: .ok,
                planName: planTitle,
                primaryHeadline: String(localized: "本月 \(remText)"),
                windows: [
                    QuotaWindow(
                        label: String(localized: "本月"),
                        usedPercent: usedPct,
                        remainingText: remText,
                        detailText: details.isEmpty ? nil : details.joined(separator: " · "),
                        resetDate: resetDate
                    )
                ],
                rawResponseSnippet: rawSnippet
            )
        }

        if let infos = dataObj["balance_infos"] as? [[String: Any]], !infos.isEmpty {
            let isAvailable = dataObj["is_available"] as? Bool ?? true
            let sortedInfos = infos.sorted { a, b in
                let ca = (a["currency"] as? String ?? "").uppercased()
                let cb = (b["currency"] as? String ?? "").uppercased()
                func rank(_ c: String) -> Int {
                    if c == "CNY" { return 0 }
                    if c == "USD" { return 1 }
                    return 2
                }
                let ra = rank(ca), rb = rank(cb)
                return ra != rb ? ra < rb : ca < cb
            }

            var windows: [QuotaWindow] = []
            var headlineParts: [String] = []
            for info in sortedInfos {
                let currency = info["currency"] as? String ?? "CNY"
                let symbol = currency == "USD" ? "$" : (currency == "CNY" ? "¥" : "\(currency) ")
                let total = stringValue(info["total_available"] ?? info["total_balance"]) ?? "0.00"
                let cash = stringValue(info["cash_balance"]) ?? "0.00"
                let gift = stringValue(info["gift_balance"]) ?? "0.00"

                headlineParts.append("\(symbol)\(total)")
                windows.append(QuotaWindow(
                    label: String(localized: "余额 (\(currency))"),
                    usedPercent: nil,
                    remainingText: "\(symbol)\(total)",
                    detailText: String(localized: "现金 \(symbol)\(cash) · 赠送 \(symbol)\(gift)")
                ))
            }

            return QuotaSnapshot(
                accountId: account.id,
                status: .ok,
                planName: isAvailable ? String(localized: "小米 MiMo 余额") : String(localized: "余额不足"),
                primaryHeadline: headlineParts.joined(separator: " · "),
                windows: windows,
                rawResponseSnippet: rawSnippet
            )
        }

        if let balance = doubleValue(dataObj["total_balance"] ?? dataObj["balance"]) {
            let formatted = String(format: "¥%.2f", balance)
            return QuotaSnapshot(
                accountId: account.id,
                status: .ok,
                planName: String(localized: "小米 MiMo"),
                primaryHeadline: formatted,
                windows: [
                    QuotaWindow(label: String(localized: "余额"), usedPercent: nil, remainingText: formatted)
                ],
                rawResponseSnippet: rawSnippet
            )
        }

        return parseWindowedPlan(json: json, account: account, rawSnippet: rawSnippet)
    }

    private func percentValue(_ any: Any?) -> Double? {
        if let v = doubleValue(any) { return v }
        if let str = any as? String {
            let cleaned = str.replacingOccurrences(of: "%", with: "").trimmingCharacters(in: .whitespacesAndNewlines)
            if let d = Double(cleaned), d.isFinite {
                return d
            }
        }
        return nil
    }

    private func formatCompactNumber(_ value: Double) -> String {
        if value >= 1_000_000_000 {
            return String(format: "%.1fB", value / 1_000_000_000)
        }
        if value >= 1_000_000 {
            return String(format: "%.1fM", value / 1_000_000)
        }
        if value >= 1_000 {
            return String(format: "%.1fK", value / 1_000)
        }
        return String(format: "%.0f", value)
    }

    private func errorSnapshot(_ account: AccountConfig, _ msg: String, _ rawSnippet: String?) -> QuotaSnapshot {
        QuotaSnapshot(
            accountId: account.id,
            status: .error(msg),
            primaryHeadline: msg,
            windows: [],
            rawResponseSnippet: rawSnippet
        )
    }
}
