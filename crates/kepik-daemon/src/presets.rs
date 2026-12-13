//! Reviewed OpenAI Chat Completions origins. No dynamic endpoint from
//! a network catalog may decide where a user's credential gets sent.
//! Endpoint reference: https://models.dev/ and the provider documentation.
mod plans;
pub(crate) use plans::{key_allowed, plan, RETIRED_ZAI};

pub(crate) struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    pub origin: &'static str,
    pub env: &'static str,
}

macro_rules! presets {
    ($(($id:literal,$label:literal,$origin:literal,$env:literal)),* $(,)?)=>{
        pub(crate) const PRESETS:&[Preset]=&[$(Preset{id:$id,label:$label,origin:$origin,env:$env}),*];
    }
}
presets![
    (
        "go",
        "OpenCode Go",
        "https://opencode.ai/inference/go/openai",
        "OPENCODE_GO_API_KEY"
    ),
    (
        "minimax-plan",
        "MiniMax M Plan (Token / Coding Plan)",
        "https://api.minimax.io",
        "MINIMAX_PLAN_API_KEY"
    ),
    (
        "kimi-cn",
        "Kimi Code Plan (China)",
        "https://api.kimi.com/coding",
        "KIMI_CODING_CN_KEY"
    ),
    (
        "kimi",
        "Kimi Code Plan",
        "https://api.kimi.ai/coding",
        "KIMI_CODING_KEY"
    ),
    (
        "alibaba-plan",
        "Alibaba Coding Plan",
        "https://coding-intl.dashscope.aliyuncs.com",
        "ALIBABA_CODING_PLAN_API_KEY"
    ),
    (
        "qwen-plan",
        "QwenCloud Token Plan",
        "https://token-plan.maas.qwencloudapi.com/compatible-mode",
        "ALIBABA_TOKEN_PLAN_API_KEY"
    ),
    (
        "step-plan",
        "StepFun Step Plan",
        "https://api.stepfun.ai/step_plan",
        "STEPFUN_PLAN_API_KEY"
    ),
    (
        "mimo-plan",
        "Xiaomi Token Plan (EU)",
        "https://token-plan-ams.xiaomimimo.com",
        "XIAOMI_PLAN_API_KEY"
    ),
    (
        "umans",
        "Umans (prepaid)",
        "https://api.code.umans.ai",
        "UMANS_AI_CODING_PLAN_API_KEY"
    ),
    (
        "scnet",
        "SCNet Token Plan",
        "https://api.scnet.cn/api/llm",
        "SCNET_TOKEN_PLAN_API_KEY"
    ),
    (
        "ollama",
        "Ollama Cloud",
        "https://ollama.com",
        "OLLAMA_API_KEY"
    ),
    ("poe", "Poe", "https://api.poe.com", "POE_API_KEY"),
    (
        "opencode",
        "OpenCode Console",
        "https://opencode.ai/inference/openai",
        "OPENCODE_API_KEY"
    ),
    (
        "minimax",
        "MiniMax API (pay as you go)",
        "https://api.minimax.io",
        "MINIMAX_API_KEY"
    ),
    (
        "zai-api",
        "Z.ai API (pay as you go)",
        "https://api.z.ai/api/paas/v4",
        "ZAI_API_KEY"
    ),
    (
        "deepseek",
        "DeepSeek",
        "https://api.deepseek.com",
        "DEEPSEEK_API_KEY"
    ),
    (
        "mistral",
        "Mistral AI",
        "https://api.mistral.ai",
        "MISTRAL_API_KEY"
    ),
    ("xai", "xAI", "https://api.x.ai", "XAI_API_KEY"),
    (
        "moonshot",
        "Moonshot AI",
        "https://api.moonshot.ai",
        "MOONSHOT_API_KEY"
    ),
    (
        "groq",
        "Groq",
        "https://api.groq.com/openai",
        "GROQ_API_KEY"
    ),
    (
        "nvidia",
        "NVIDIA",
        "https://integrate.api.nvidia.com",
        "NVIDIA_API_KEY"
    ),
    (
        "hf",
        "Hugging Face",
        "https://router.huggingface.co",
        "HF_TOKEN"
    ),
    (
        "together",
        "Together AI",
        "https://api.together.xyz",
        "TOGETHER_API_KEY"
    ),
    (
        "cerebras",
        "Cerebras",
        "https://api.cerebras.ai",
        "CEREBRAS_API_KEY"
    ),
    (
        "fireworks",
        "Fireworks AI",
        "https://api.fireworks.ai/inference",
        "FIREWORKS_API_KEY"
    ),
    (
        "qwen",
        "Alibaba Cloud",
        "https://dashscope-intl.aliyuncs.com/compatible-mode",
        "DASHSCOPE_API_KEY"
    ),
    (
        "scaleway",
        "Scaleway",
        "https://api.scaleway.ai",
        "SCALEWAY_API_KEY"
    ),
    (
        "xiaomi",
        "Xiaomi MiMo",
        "https://api.xiaomimimo.com",
        "XIAOMI_API_KEY"
    ),
    (
        "stepfun",
        "StepFun",
        "https://api.stepfun.ai",
        "STEPFUN_API_KEY"
    ),
    (
        "sambanova",
        "SambaNova",
        "https://api.sambanova.ai",
        "SAMBANOVA_API_KEY"
    ),
    (
        "nebius",
        "Nebius",
        "https://api.tokenfactory.nebius.com",
        "NEBIUS_API_KEY"
    ),
    (
        "siliconflow",
        "SiliconFlow",
        "https://api.siliconflow.com",
        "SILICONFLOW_API_KEY"
    ),
    (
        "chutes",
        "Chutes",
        "https://llm.chutes.ai",
        "CHUTES_API_KEY"
    ),
    (
        "helicone",
        "Helicone",
        "https://ai-gateway.helicone.ai",
        "HELICONE_API_KEY"
    ),
    (
        "digitalocean",
        "DigitalOcean",
        "https://inference.do-ai.run",
        "DIGITALOCEAN_ACCESS_TOKEN"
    ),
    (
        "baseten",
        "Baseten",
        "https://inference.baseten.co",
        "BASETEN_API_KEY"
    ),
    (
        "wandb",
        "Weights & Biases",
        "https://api.inference.wandb.ai",
        "WANDB_API_KEY"
    ),
    (
        "prime",
        "Prime Intellect",
        "https://api.pinference.ai",
        "PRIME_API_KEY"
    ),
    (
        "friendli",
        "Friendli",
        "https://api.friendli.ai/serverless",
        "FRIENDLI_TOKEN"
    ),
    (
        "featherless",
        "Featherless AI",
        "https://api.featherless.ai",
        "FEATHERLESS_API_KEY"
    ),
];
pub(crate) fn find(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}
pub(crate) fn key_name(id: &str) -> Option<&'static str> {
    match id {
        "openai" => Some("OPENAI_API_KEY"),
        "anthropic" => Some("ANTHROPIC_API_KEY"),
        "google" => Some("GEMINI_API_KEY"),
        _ => find(id).map(|p| p.env),
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn presets_use_unique_keys_and_fixed_https_origins() {
        let mut keys = std::collections::BTreeSet::new();
        for p in super::PRESETS {
            assert!(keys.insert(p.env));
            assert_eq!(super::find(p.id).unwrap().origin, p.origin);
            let url = reqwest::Url::parse(p.origin).unwrap();
            assert_eq!(url.scheme(), "https");
            assert!(url.username().is_empty() && url.password().is_none() && url.query().is_none());
        }
    }
}
