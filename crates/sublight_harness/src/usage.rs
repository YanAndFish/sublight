//! How much of the model's context window a conversation fills. The harness keeps nothing between
//! requests: each main-agent model call records the size of its input on a message it stores, and
//! every figure comes from the latest such record in the root task.

use api::response_event::stream_finished::ConversationUsageMetadata;
use warp_multi_agent_api as api;

use crate::chat_completions::wire::{ChatMessage, ToolDefinition, Usage};
use crate::compaction;
use crate::server_data::{InputUsage, ServerData};

/// ASCII characters per token, for an estimate. Any other character counts as a token of its own:
/// close for CJK text, and on the high side elsewhere.
const ASCII_CHARS_PER_TOKEN: u64 = 4;
/// What an image is estimated to take, in tokens: about what providers charge for one at the
/// client's limit of 1.15 megapixels.
const IMAGE_TOKENS: u64 = 1_600;

/// An estimate of the input tokens of a model call that sends `messages` and offers `tools`.
pub(crate) fn estimate(messages: &[ChatMessage], tools: &[ToolDefinition]) -> u64 {
    let mut counter = Counter::default();
    for message in messages {
        let (texts, images) = message.contents();
        for text in texts {
            counter.add(text);
        }
        counter.images += images as u64;
    }
    for tool in tools {
        counter.add(tool.name);
        counter.add(tool.description);
        counter.add(&tool.parameters.to_string());
    }
    counter.tokens()
}

#[derive(Default)]
struct Counter {
    ascii: u64,
    other: u64,
    images: u64,
}

impl Counter {
    fn add(&mut self, text: &str) {
        for character in text.chars() {
            if character.is_ascii() {
                self.ascii += 1;
            } else {
                self.other += 1;
            }
        }
    }

    fn tokens(&self) -> u64 {
        self.ascii.div_ceil(ASCII_CHARS_PER_TOKEN) + self.other + self.images * IMAGE_TOKENS
    }
}

/// The record of a model call whose input was estimated at `estimate`: the input tokens `reported`
/// gives, or the estimate when the endpoint reported none.
pub(crate) fn record(reported: Option<Usage>, estimate: u64) -> InputUsage {
    match reported
        .map(|usage| usage.input)
        .filter(|&tokens| tokens > 0)
    {
        Some(tokens) => InputUsage {
            tokens,
            estimated: false,
            estimate,
        },
        None => InputUsage {
            tokens: estimate,
            estimated: true,
            estimate,
        },
    }
}

/// The latest record in `history` from its compaction point on: the inputs before it are gone.
pub(crate) fn latest(history: &[api::Message]) -> Option<InputUsage> {
    history[compaction::point(history).unwrap_or(0)..]
        .iter()
        .rev()
        .find_map(|message| ServerData::read(&message.server_message_data).usage)
}

/// What a stream reports of the conversation: the share of `window` that the `latest` record's
/// input took, and whether the conversation was `summarized`.
pub(crate) fn metadata(
    latest: Option<InputUsage>,
    summarized: bool,
    window: u32,
) -> ConversationUsageMetadata {
    let tokens = latest.map_or(0, |latest| latest.tokens);
    ConversationUsageMetadata {
        context_window_usage: (tokens as f64 / f64::from(window.max(1))).min(1.0) as f32,
        summarized,
        ..Default::default()
    }
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
