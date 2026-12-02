//! Model pricing table (USD per 1M tokens) and spend calculation.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Usage {
    #[serde(rename = "in")]
    pub input: u64,
    #[serde(rename = "out")]
    pub output: u64,
    #[serde(default, rename = "cacheRead")]
    pub cache_read: u64,
    #[serde(default, rename = "cacheWrite")]
    pub cache_write: u64,
}

impl Usage {
    pub fn add(&mut self, other: &Usage) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
    }
}

struct PriceSpec {
    prefix: &'static str,
    input_per_m: f64,
    output_per_m: f64,
}

const PRICES: &[PriceSpec] = &[
    PriceSpec { prefix: "claude-opus-4", input_per_m: 15.0, output_per_m: 75.0 },
    PriceSpec { prefix: "claude-sonnet-4", input_per_m: 3.0, output_per_m: 15.0 },
    PriceSpec { prefix: "claude-3-7-sonnet", input_per_m: 3.0, output_per_m: 15.0 },
    PriceSpec { prefix: "claude-3-5-sonnet", input_per_m: 3.0, output_per_m: 15.0 },
    PriceSpec { prefix: "claude-haiku-4", input_per_m: 0.8, output_per_m: 4.0 },
    PriceSpec { prefix: "claude-3-5-haiku", input_per_m: 0.8, output_per_m: 4.0 },
    PriceSpec { prefix: "gpt-5", input_per_m: 2.5, output_per_m: 10.0 },
    PriceSpec { prefix: "gpt-4.1-mini", input_per_m: 0.4, output_per_m: 1.6 },
    PriceSpec { prefix: "gpt-4.1", input_per_m: 2.0, output_per_m: 8.0 },
    PriceSpec { prefix: "gpt-4o-mini", input_per_m: 0.15, output_per_m: 0.6 },
    PriceSpec { prefix: "gpt-4o", input_per_m: 2.5, output_per_m: 10.0 },
    PriceSpec { prefix: "o3-mini", input_per_m: 1.1, output_per_m: 4.4 },
    PriceSpec { prefix: "o4-mini", input_per_m: 1.1, output_per_m: 4.4 },
    PriceSpec { prefix: "o3", input_per_m: 2.0, output_per_m: 8.0 },
    PriceSpec { prefix: "gemini-2.5-pro", input_per_m: 1.25, output_per_m: 10.0 },
    PriceSpec { prefix: "gemini-2.5-flash", input_per_m: 0.15, output_per_m: 0.6 },
    PriceSpec { prefix: "gemini-2.0-flash", input_per_m: 0.1, output_per_m: 0.4 },
    PriceSpec { prefix: "deepseek-chat", input_per_m: 0.27, output_per_m: 1.1 },
    PriceSpec { prefix: "deepseek-reasoner", input_per_m: 0.55, output_per_m: 2.19 },
    PriceSpec { prefix: "grok-4", input_per_m: 3.0, output_per_m: 15.0 },
    PriceSpec { prefix: "grok-3", input_per_m: 3.0, output_per_m: 15.0 },
    PriceSpec { prefix: "goated-", input_per_m: 0.0, output_per_m: 0.0 },
];

pub fn cost_usd(model: &str, usage: &Usage) -> Option<f64> {
    let bare = model.rsplit('/').next().unwrap_or(model).to_lowercase();
    let spec = PRICES.iter().find(|p| bare.starts_with(p.prefix))?;
    let in_cost = (usage.input as f64 / 1_000_000.0) * spec.input_per_m;
    let out_cost = (usage.output as f64 / 1_000_000.0) * spec.output_per_m;
    let cache_read_cost = (usage.cache_read as f64 / 1_000_000.0) * spec.input_per_m * 0.1;
    let cache_write_cost = (usage.cache_write as f64 / 1_000_000.0) * spec.input_per_m * 1.25;
    Some(in_cost + out_cost + cache_read_cost + cache_write_cost)
}

pub fn fmt_usd(usd: f64) -> String {
    if usd < 0.01 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pricing_and_cache_multipliers() {
        let u = Usage {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 1_000_000,
            cache_write: 1_000_000,
        };
        let c = cost_usd("anthropic/claude-sonnet-4-5", &u).unwrap();
        // 3.0 + 15.0 + 0.3 + 3.75 = 22.05
        assert!((c - 22.05).abs() < 1e-6);
        assert!(cost_usd("unknown/foo", &u).is_none());
    }
}
