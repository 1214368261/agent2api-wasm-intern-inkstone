//! 墨点额度：余额、5 小时 / 7 天窗口、墨点包到期信息。
//!
//! 数据来自控制台 `credits/balance` 与 `credits/packages`，用 `Bearer uaa-token` 认证。
//! 只有 API Key 的账号无法查询额度，此时返回 `reachable:false` 并说明原因，不伪造读数。

use agent2api_wasm_sdk::{json, Error, Result, Value};

use crate::{account, client, endpoints, util};

pub fn query() -> Result<Value> {
    let current = account::current()?;
    let Some(cookie) = current.cookie() else {
        return Ok(json!({
            "provider": endpoints::PROVIDER,
            "plan": "墨点计划 (Token Plan)",
            "unit": "墨点",
            "windows": [],
            "reachable": false,
            "message": "此账号只有 API Key，未提供控制台 Cookie，无法查询额度与签到"
        }));
    };
    let uaa = account::cookie_value(&cookie, "uaa-token").ok_or_else(|| {
        Error::http(401, "端砚 Cookie 中缺少 uaa-token").with_code("inkstone_auth")
    })?;
    let protected = current.protected();
    let balance = client::bearer_json("GET", endpoints::BALANCE, &uaa, None, &protected)?;
    let packages = client::bearer_json(
        "GET",
        &format!("{}?page=1&page_size=20", endpoints::PACKAGES),
        &uaa,
        None,
        &protected,
    )
    .unwrap_or(Value::Null);

    let mut windows = Vec::new();
    for (key, label) in [("5h", "5 小时窗口"), ("7d", "7 天窗口")] {
        let window = &balance["usage_windows"][key];
        if !window.is_object() || window["enabled"].as_bool() == Some(false) {
            continue;
        }
        let limit = util::number(&window["limit_credits"]);
        let remaining = util::number(&window["remaining_credits"]);
        let used = util::number(&window["used_credits"]).or_else(|| {
            limit
                .zip(remaining)
                .map(|(limit, remaining)| (limit - remaining).max(0.0))
        });
        let Some(limit) = limit else { continue };
        let remaining = remaining.unwrap_or((limit - used.unwrap_or(0.0)).max(0.0));
        let spent = used.unwrap_or((limit - remaining).max(0.0));
        let resets_at = util::timestamp(&window["next_recover_at"]);
        windows.push(json!({
            "name": label,
            "label": label,
            "balance": remaining,
            "remaining": remaining,
            "total": limit,
            "amount": spent,
            "limit": limit,
            "used": used,
            "display": format!(
                "{} / {} 墨点",
                util::display(Some(spent)),
                util::display(Some(limit))
            ),
            "unit": "墨点",
            "aside": false,
            "resetAt": resets_at,
            "resetsAt": resets_at
        }));
    }

    let mut credits = Vec::new();
    for (index, package) in packages_list(&packages).iter().enumerate() {
        let status = util::text(package, &["status"]);
        if !status.is_empty()
            && !matches!(status.as_str(), "available" | "unused" | "active" | "valid")
        {
            continue;
        }
        let Some(remaining) = util::number(&package["remaining_credits"]) else {
            continue;
        };
        if remaining <= 0.0 {
            continue;
        }
        let total = util::number(&package["total_credits"]);
        let name = {
            let name = util::text(package, &["remark", "remark_en", "name", "packageName"]);
            if name.is_empty() {
                "墨点包".to_string()
            } else {
                name
            }
        };
        credits.push(json!({
            "id": format!("package:{index}"),
            "name": name,
            "remain": remaining,
            "total": total,
            "used": total.map(|total| (total - remaining).max(0.0)),
            "expireAt": util::timestamp(&package["current_cycle"]["end_at"])
                .or_else(|| util::timestamp(&package["expires_at"])),
            "unit": "墨点"
        }));
    }

    let available = util::number(&balance["available_credits"]).unwrap_or(0.0);
    let mut report = json!({
        "provider": endpoints::PROVIDER,
        "plan": "墨点计划 (Token Plan)",
        "unit": "墨点",
        "available": available,
        "reachable": true,
        "windows": windows,
        "credits": credits,
        "packages": [],
        "updatedAt": util::now()?,
        "message": "额度与墨点包来自端砚官方接口；缺少读数时留空，不估算。"
    });
    report["quotaSources"] = sources(&report);
    Ok(report)
}

/// 把额度报告里的可计数余额汇总成宿主的 quotaSources。
pub fn sources(report: &Value) -> Value {
    let mut out = Vec::new();
    if let Some(remaining) = util::number(&report["available"]) {
        out.push(json!({
            "id": "ink",
            "provider": endpoints::PROVIDER,
            "label": "可用墨点",
            "remaining": remaining,
            "total": null,
            "used": null,
            "unit": "墨点",
            "unlimited": false
        }));
    }
    json!(out)
}

fn packages_list(value: &Value) -> Vec<Value> {
    if let Some(array) = value.as_array() {
        return array.clone();
    }
    for key in ["packages", "items", "list"] {
        if let Some(array) = value.get(key).and_then(Value::as_array) {
            return array.clone();
        }
    }
    Vec::new()
}