//! 每月免费墨点领取。
//!
//! 端砚的 `users/free-grant` 是官方幂等接口：同一账号同一周期重复调用不会重复发放。
//! 插件在本地记录 `YYYY-MM` 已领取状态，避免重复点击；状态冲突时以 409 拒绝，
//! 不做任何“补签”或余额猜测。

use agent2api_wasm_sdk::{json, state, Error, Result, Value};

use crate::{account, client, endpoints, util};

const KEY: &str = "inkstoneFreeGrant";
const SCHEMA: u32 = 1;

/// 查询本月领取状态（只读，不触发领取）。
pub fn status() -> Result<Value> {
    let current = account::current()?;
    let month = month(util::now()?)?;
    let saved = state::get(state::Scope::Account, KEY, SCHEMA)?;
    let saved_state = if saved.compatible {
        let identity = account::identity(&current["secret"])?;
        if saved.value["month"] == json!(month) && saved.value["identity"] == json!(identity) {
            util::text(&saved.value, &["state"])
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    Ok(json!({
        "day": month,
        "hasIssued": null,
        "savedState": saved_state,
        "message": "端砚免费墨点为每月幂等领取；点击签到即调用官方发放接口，重复点击不会重复发放"
    }))
}

/// 执行领取。结果 outcome ∈ claimed / done / failed。
pub fn claim() -> Result<Value> {
    let current = account::current()?;
    let now = util::now()?;
    let month = month(now)?;
    let identity = account::identity(&current["secret"])?;
    let uaa = account::uaa_token(&current["secret"]);
    if uaa.is_empty() {
        return Err(Error::http(401, "签到需要 uaa-token，请重新登录或使用包含 uaa-token 的凭据"));
    }
    let mut protected = account::protected(&current["secret"]);
    if uaa.len() >= 8 {
        protected.push(uaa.clone());
    }

    let saved = state::get(state::Scope::Account, KEY, SCHEMA)?;
    if !saved.compatible {
        return Ok(report("failed", "签到记录版本不兼容，未提交", None));
    }
    let saved_state = if saved.value["month"] == json!(month)
        && saved.value["identity"] == json!(identity)
    {
        util::text(&saved.value, &["state"])
    } else {
        String::new()
    };
    if saved_state == "claimed" {
        return Ok(report("done", "本月免费墨点已领取（本地记录），未重复提交", None));
    }

    account::unchanged(&current)?;
    match client::bearer_json(
        "POST",
        endpoints::FREE_GRANT,
        &uaa,
        Some(&json!({})),
        &protected,
    ) {
        Ok(value) => {
            // 官方响应（实测）：{next_action:"none"|..., has_received:bool, pkg_id, received_at}
            // has_received=true 表示本周期已发放过，本次调用没有新发放 → done（已领取）。
            let received = value["has_received"]
                .as_bool()
                .or_else(|| value["received"].as_bool());
            let next_action = util::text(&value, &["next_action"]);
            let credited = util::number(&value["credits"])
                .or_else(|| util::number(&value["amount"]));
            if received == Some(true) {
                save(&current, &saved, &month, &identity, now)?;
                return Ok(report("done", "本月免费墨点已领取（官方记录）", credited));
            }
            if received == Some(false)
                && matches!(next_action.as_str(), "" | "none" | "not_eligible")
                && credited.unwrap_or(0.0) <= 0.0
            {
                return Ok(report("inactive", "当前没有可领取的免费墨点", credited));
            }
            save(&current, &saved, &month, &identity, now)?;
            Ok(report("claimed", "官方已确认本月免费墨点发放", credited))
        }
        Err(error) => Ok(report("failed", &error.message, None)),
    }
}

fn month(now: i64) -> Result<String> {
    let date = util::date(now)?;
    Ok(date.chars().take(7).collect())
}

fn report(outcome: &str, message: &str, credit: Option<f64>) -> Value {
    json!({
        "outcome": outcome,
        "message": message,
        "credit": credit,
        "streak": null
    })
}

fn save(
    current: &Value,
    saved: &state::Snapshot,
    month: &str,
    identity: &str,
    now: i64,
) -> Result<()> {
    account::unchanged(&current)?;
    let value = json!({
        "month": month,
        "identity": identity,
        "state": "claimed",
        "at": now
    });
    let updated = state::compare_exchange(
        state::Scope::Account,
        KEY,
        SCHEMA,
        saved.revision,
        value,
        0,
    )?;
    if !updated {
        return Err(Error::http(409, "端砚签到记录已变化，未重复提交")
            .with_code("inkstone_state_conflict"));
    }
    Ok(())
}