//! What models cost.

use serde_json::Value;
use std::collections::HashMap;

/// Dollars for a single token.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rates {
    pub input: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    /// For an hour instead of minutes.
    pub cache_write_long: f64,
    pub output: f64,
}

impl Rates {
    /// Rates that are not given are those of `other`.
    fn read(pricing: &Value, other: Option<Self>) -> Option<Self> {
        let rate = |name: &str| {
            let rate: f64 = pricing[name].as_str()?.parse().ok()?;
            // Below zero means that it depends on the request.
            (rate >= 0.).then_some(rate)
        };
        let input = rate("prompt").or(other.map(|o| o.input))?;
        let cache_write = rate("input_cache_write").or(other.map(|o| o.cache_write));
        let cache_write = cache_write.unwrap_or(input);
        let long = rate("input_cache_write_1h").or(other.map(|o| o.cache_write_long));
        Some(Self {
            input,
            cache_read: rate("input_cache_read")
                .or(other.map(|o| o.cache_read))
                .unwrap_or(input),
            cache_write,
            cache_write_long: long.unwrap_or(cache_write),
            output: rate("completion").or(other.map(|o| o.output))?,
        })
    }
}

/// What a model costs, which can depend on how long the request is.
#[derive(Clone, Debug, PartialEq)]
pub struct Price {
    usual: Rates,
    /// The rates from so many tokens on, shortest first.
    longer: Vec<(u64, Rates)>,
}

impl Price {
    fn read(pricing: &Value) -> Option<Self> {
        let usual = Rates::read(pricing, None)?;
        let longer = pricing["overrides"].as_array().into_iter().flatten();
        let longer = longer.filter_map(|rates| {
            let from = rates["min_prompt_tokens"].as_u64()?;
            Some((from, Rates::read(rates, Some(usual))?))
        });
        let mut longer: Vec<_> = longer.collect();
        longer.sort_by_key(|(from, _)| *from);
        Some(Self { usual, longer })
    }

    /// The rates for a request of so many tokens.
    pub fn rates(&self, prompt: u64) -> Rates {
        let mut longer = self.longer.iter().rev();
        let found = longer.find(|(from, _)| *from <= prompt);
        found.map_or(self.usual, |(_, rates)| *rates)
    }
}

/// The prices of all models.
#[derive(Clone, Debug, Default)]
pub struct Prices(HashMap<String, Price>);

impl Prices {
    pub(crate) fn read(models: &[Value]) -> Self {
        let prices = models.iter().filter_map(|model| {
            // A colon marks other terms, such as answers hours later.
            let id = model["id"].as_str().filter(|id| !id.contains(':'))?;
            Some((plain(id), Price::read(&model["pricing"])?))
        });
        Self(prices.collect())
    }

    /// The price of a model by its maker and the name that the maker gives it.
    pub fn find(&self, maker: &str, model: &str) -> Option<&Price> {
        // Such as `[1m]` for a larger context.
        let model = model.split('[').next().unwrap_or_default();
        let undated = model
            .rsplit_once('-')
            .filter(|(_, date)| date.len() == 8 && date.bytes().all(|byte| byte.is_ascii_digit()));
        let model = undated.map_or(model, |(model, _)| model);
        self.0.get(&plain(&format!("{maker}/{model}")))
    }
}

/// Versions are written with dots or with dashes.
fn plain(id: &str) -> String {
    id.to_lowercase().replace('.', "-")
}
