//! Fixed subscription routes reviewed in docs/PLANS.md. Keys are never selected
//! by model name. A catalog lists choices, not a claim about a user's allowance.
use super::Preset;
use serde_json::{json, Value};

pub(crate) const RETIRED_ZAI: &str =
    "Z.ai limits Coding Plan to approved tools. Remove the saved key or use a separate API account.";

pub(crate) struct Plan {
    pub key_hint: &'static str,
    pub billing: &'static str,
    pub manage_url: &'static str,
    pub models: &'static [&'static str],
}

pub(crate) fn plan(id: &str) -> Option<Plan> {
    Some(match id {
        "minimax-plan" => Plan {
            key_hint: "sk-cp-",
            billing: "M Plan uses remaining Credits after the included quota.",
            manage_url: "https://platform.minimax.io/console/plan",
            models: &["MiniMax-M4", "MiniMax-M3.1-Flash", "MiniMax-M3"],
        },
        "kimi" | "kimi-cn" => Plan {
            key_hint: "Kimi Code",
            billing: "Kimi Code membership for coding. Models depend on your tier.",
            manage_url: "https://www.kimi.com/code/docs/en/",
            models: &[
                "k3.1-pro",
                "kimi-for-coding",
                "k3.1-pro-highspeed",
                "kimi-for-coding-highspeed",
            ],
        },
        "alibaba-plan" => Plan {
            key_hint: "sk-sp-",
            billing: "Coding Plan quota for interactive coding only.",
            manage_url: "https://www.alibabacloud.com/help/en/model-studio/coding-plan",
            models: &[
                "qwen3.7-plus",
                "qwen3.6-plus",
                "qwen3.5-plus",
                "kimi-k2.5",
                "glm-5",
                "MiniMax-M2.5",
            ],
        },
        "qwen-plan" => Plan {
            key_hint: "sk-sp-",
            billing: "QwenCloud Token Plan credits. Singapore, interactive use only.",
            manage_url: "https://docs.qwencloud.com/token-plan/overview",
            models: &[
                "qwen4-max",
                "qwen3.8-max",
                "qwen3.8-flash",
                "qwen3.7-max",
                "qwen3.7-plus",
            ],
        },
        "scnet" => Plan {
            key_hint: "sk-tp-",
            billing: "SCNet Token Plan credits for interactive use only.",
            manage_url: "https://www.scnet.cn/help/docs/mainsite/maas/plans/faq.html",
            models: &[],
        },
        "go" => Plan {
            key_hint: "OpenCode Go",
            billing: "Go can spend Console funds if Use balance is enabled.",
            manage_url: "https://opencode.ai/docs/console/go/",
            models: &[],
        },
        "mimo-plan" => Plan {
            key_hint: "MiMo Token Plan",
            billing: "Check EU plan access and overage settings with Xiaomi.",
            manage_url: "https://platform.xiaomimimo.com/",
            models: &[],
        },
        "step-plan" => Plan {
            key_hint: "Step Plan",
            billing: "Check plan access and overage settings with StepFun.",
            manage_url: "https://platform.stepfun.ai/",
            models: &[],
        },
        _ => return None,
    })
}

impl Preset {
    pub(crate) fn describe(&self) -> Value {
        let mut info = json!({
            "id":self.id, "label":self.label, "env":self.env, "origin":self.origin, "plan":false
        });
        if let Some(plan) = plan(self.id) {
            info["plan"] = json!(true);
            info["key_hint"] = json!(plan.key_hint);
            info["billing"] = json!(plan.billing);
            info["manage_url"] = json!(plan.manage_url);
        }
        info
    }
}

// Reject meter/plan mix-ups before persistence and again when resolving a
// restored or environment key. An unrecognized format must never authorize a
// general-purpose key at a shared metered origin.
pub(crate) fn key_allowed(id: &str, key: &str) -> Result<(), &'static str> {
    let prefixed = |prefix| {
        key.strip_prefix(prefix)
            .is_some_and(|tail| !tail.is_empty())
    };
    match id {
        "minimax-plan" if !prefixed("sk-cp-") => {
            Err("Use a MiniMax subscription key beginning with sk-cp-.")
        }
        "alibaba-plan" | "qwen-plan" if !prefixed("sk-sp-") => {
            Err("Use a plan key beginning with sk-sp-.")
        }
        "scnet" if !prefixed("sk-tp-") => Err("Use an SCNet Token Plan key beginning with sk-tp-."),
        "minimax" if key.starts_with("sk-cp-") => {
            Err("Select MiniMax M Plan for this subscription key.")
        }
        "qwen" if key.starts_with("sk-sp-") => {
            Err("Select the matching Coding Plan or Token Plan for this key.")
        }
        "zai" => Err(RETIRED_ZAI),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::{find, key_name};

    #[test]
    fn plan_and_metered_keys_are_never_interchanged() {
        for (plan_id, api_id, prefix) in [
            ("minimax-plan", "minimax", "sk-cp-"),
            ("alibaba-plan", "qwen", "sk-sp-"),
            ("qwen-plan", "qwen", "sk-sp-"),
        ] {
            let fixture = format!("{prefix}fixture");
            assert!(key_allowed(plan_id, &fixture).is_ok());
            assert!(key_allowed(api_id, &fixture).is_err());
            assert!(key_allowed(plan_id, "sk-api-fixture").is_err());
            assert!(key_allowed(plan_id, prefix).is_err());
            assert_ne!(key_name(plan_id), key_name(api_id));
            assert_eq!(find(api_id).unwrap().describe()["plan"], false);
        }
        assert!(key_allowed("scnet", "sk-api-fixture").is_err());
        assert!(key_allowed("scnet", "sk-tp-fixture").is_ok());
        assert_eq!(key_name("kimi"), Some("KIMI_CODING_KEY"));
        assert_ne!(key_name("kimi"), key_name("kimi-cn"));
        assert_ne!(key_name("kimi"), key_name("moonshot"));
        assert_ne!(
            find("kimi").unwrap().origin,
            find("kimi-cn").unwrap().origin
        );
        assert!(key_name("zai").is_none());
    }
}
