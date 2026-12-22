use super::*;
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Usage {
    pub(super) seconds: f64,
    pub(super) input: f64,
    pub(super) output: f64,
}

impl Usage {
    pub(super) fn record(previous: Option<&Self>, sample: &Experience) -> Self {
        let seconds = sample.elapsed.as_secs_f64();
        let input = sample.spend.input_tokens as f64;
        let output = sample.spend.output_tokens as f64;
        let Some(old) = previous else {
            return Self {
                seconds,
                input,
                output,
            };
        };
        let average = |prior: f64, value: f64| 0.8 * prior + 0.2 * value;
        // 两项都为零时没有可用的计费样本，延迟仍可独立统计。
        let (input, output) = if input + output == 0. {
            (old.input, old.output)
        } else if old.input + old.output == 0. {
            (input, output)
        } else {
            (average(old.input, input), average(old.output, output))
        };
        Self {
            seconds: average(old.seconds, seconds),
            input,
            output,
        }
    }
}

/// 同一域采用同一货币。没有实际用量时使用宿主的单任务估算。
#[derive(Clone, Debug)]
pub struct ModelPrice {
    /// 每百万输入 token 的费用。
    pub input: f64,
    /// 每百万输出 token 的费用。
    pub output: f64,
    /// 启动时或缺少用量时的任务成本。
    pub estimate: f64,
    /// 初始延迟估计。
    pub latency: Duration,
}

/// 由宿主在当前任务域显式授权的价格与取舍，不随检查点恢复。
pub struct RoutingCosts {
    /// 按实际模型标识索引。启用后，未报价的模型不参与选择。
    pub prices: BTreeMap<String, ModelPrice>,
    /// 成本归一化尺度，必须为正数。
    pub cost_scale: f64,
    /// 延迟归一化尺度，必须大于零。
    pub latency_scale: Duration,
    /// 任务难度为 1 到 5，数值越大越重视正确性。
    pub difficulty: u8,
}
impl RoutingCosts {
    pub(super) fn penalty(&self, price: &ModelPrice, usage: Option<&Usage>) -> f64 {
        let seconds = usage.map_or(price.latency.as_secs_f64(), |u| u.seconds);
        let cost = match usage {
            Some(u) if u.input + u.output > 0. && price.input + price.output > 0. => {
                (u.input * price.input + u.output * price.output) / 1_000_000.
            }
            _ => price.estimate,
        };
        (cost / self.cost_scale + seconds / self.latency_scale.as_secs_f64())
            / f64::from(self.difficulty)
    }
}
