//! `ask_user_question`: asks the user multiple-choice questions through the client's
//! `AskUserQuestion` action.

use api::ask_user_question::question::QuestionType;
use api::ask_user_question::{MultipleChoice, Question};
use api::ask_user_question_result::answer_item::Answer;
use api::ask_user_question_result::{AnswerItem, Result as Replied};
use api::message::tool_call::Tool as Action;
use api::message::tool_call_result::Result as Outcome;
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::{Tool, non_blank, only_arguments, quoted};

pub(super) const TOOL: Tool = Tool {
    name: "ask_user_question",
    declared_as: api::ToolType::AskUserQuestion,
    // The client shows one set of questions per response, the last call's, while the earlier call
    // waits for answers no one can give.
    one_per_batch: true,
    description: DESCRIPTION,
    parameters,
    parse,
    render,
    no_result,
};

const DESCRIPTION: &str = "Asks the user multiple-choice questions and waits for the answers.

Usage:
- Ask only when the answer changes what you do next and you cannot find it out with your other \
tools.
- Put all your questions into one call, at most 5. Never send two calls of this tool in one \
response.
- Give each question 2 to 8 options that differ from each other. The user can always type an \
answer of their own, so do not add an option such as \"Other\".
- Set `multi_select` when the user may choose more than one option.
- When you would pick one of the options yourself, give its index, counted from 0, in \
`recommended_option_index`.
- The user may skip a question. Then decide on your own and tell the user what you assumed.";

/// The most questions one call asks. The client shows them one at a time, and a longer form is
/// better asked in steps.
const MAX_QUESTIONS: usize = 5;

const MIN_OPTIONS: usize = 2;

/// The most options a question offers: the client picks its buttons with the keys 1 to 9, and the
/// button after the options takes an answer of the user's own.
const MAX_OPTIONS: usize = 8;

/// The recommended option of a question without one. The protocol's integer defaults to 0, which
/// the client reads as the first option, and it reads an index outside the options as none.
const NO_RECOMMENDATION: i32 = -1;

/// The message of the error the client sends for questions cancelled before they were answered.
const CANCELLED_BY_USER: &str = "Cancelled by user";

const ARGUMENTS: [&str; 1] = ["questions"];

const QUESTION_MEMBERS: [&str; 4] = [
    "question",
    "options",
    "multi_select",
    "recommended_option_index",
];

/// The client answers with every question skipped both when the user skips them all and when the
/// profile skips questions while the conversation approves actions on its own.
const ALL_SKIPPED: &str = "No question was answered: the user skipped them all, or the app is set \
                           to skip questions while it approves actions on its own. Do not ask them \
                           again. Decide on your own and tell the user what you assumed.";

const SOME_UNANSWERED: &str = "Where a question has no answer, decide on your own and tell the \
                               user what you assumed. Do not ask it again.";

const CANCELLED: &str = "The questions were cancelled before the user answered, for example \
                         because the user sent a new message or stopped the conversation. Do not \
                         ask them again right away.";

fn parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "questions": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_QUESTIONS,
                "description": "The questions, in the order to ask them.",
                "items": {
                    "type": "object",
                    "properties": {
                        "question": {
                            "type": "string",
                            "description": "The full question, ending with a question mark."
                        },
                        "options": {
                            "type": "array",
                            "minItems": MIN_OPTIONS,
                            "maxItems": MAX_OPTIONS,
                            "items": { "type": "string" },
                            "description": "The answers to choose from, each a few words."
                        },
                        "multi_select": {
                            "type": "boolean",
                            "description": "True when the user may choose several options. \
                                            Defaults to false."
                        },
                        "recommended_option_index": {
                            "type": "integer",
                            "minimum": 0,
                            "description": "The index, counted from 0, of the option you \
                                            recommend. Leave out when you have no recommendation."
                        }
                    },
                    "required": ["question", "options"]
                }
            }
        },
        "required": ["questions"]
    })
}

fn parse(arguments: &Map<String, Value>) -> Result<Action, String> {
    Ok(Action::AskUserQuestion(api::AskUserQuestion {
        questions: questions(arguments)?,
    }))
}

/// The questions of a call, each with an id made from its position. The ids only need to tell the
/// questions of one call apart, and the same arguments always give the same ids, so a result can be
/// matched to its questions from the stored call alone.
fn questions(arguments: &Map<String, Value>) -> Result<Vec<Question>, String> {
    only_arguments(arguments, &ARGUMENTS)?;
    let questions = match arguments.get("questions") {
        Some(Value::Array(questions)) if !questions.is_empty() => questions,
        Some(_) => {
            return Err("`questions` must be an array with at least one question".to_owned());
        }
        None => return Err("`questions` is missing".to_owned()),
    };
    if questions.len() > MAX_QUESTIONS {
        return Err(format!(
            "`questions` holds {} questions, and one call asks at most {MAX_QUESTIONS}. Ask the \
             ones whose answers you need first",
            questions.len()
        ));
    }
    questions
        .iter()
        .enumerate()
        .map(|(index, item)| question(index, item))
        .collect()
}

fn question(index: usize, item: &Value) -> Result<Question, String> {
    let Value::Object(item) = item else {
        return Err(format!(
            "`questions[{index}]` must be an object with `question` and `options`"
        ));
    };
    if let Some(unknown) = item
        .keys()
        .find(|key| !QUESTION_MEMBERS.contains(&key.as_str()))
    {
        return Err(format!(
            "`questions[{index}].{unknown}` is not a member of a question, which has only \
             `question`, `options`, `multi_select` and `recommended_option_index`"
        ));
    }
    let text = non_blank(
        item.get("question"),
        &format!("questions[{index}].question"),
    )?;
    let options = options(index, item.get("options"))?;
    let is_multiselect = match item.get("multi_select") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(multi_select)) => *multi_select,
        Some(_) => {
            return Err(format!(
                "`questions[{index}].multi_select` must be true or false"
            ));
        }
    };
    let recommended_option_index = match item.get("recommended_option_index") {
        None | Some(Value::Null) => NO_RECOMMENDATION,
        Some(Value::Number(number)) => number
            .as_u64()
            .filter(|option| *option < options.len() as u64)
            .map(|option| option as i32)
            .ok_or_else(|| invalid_recommendation(index, options.len()))?,
        Some(_) => return Err(invalid_recommendation(index, options.len())),
    };
    Ok(Question {
        question_id: format!("q{}", index + 1),
        question: text,
        question_type: Some(QuestionType::MultipleChoice(MultipleChoice {
            options: options
                .into_iter()
                .map(|label| api::ask_user_question::Option { label })
                .collect(),
            recommended_option_index,
            is_multiselect,
            // The user can always answer in their own words.
            supports_other: true,
        })),
    })
}

fn options(index: usize, options: Option<&Value>) -> Result<Vec<String>, String> {
    let name = format!("questions[{index}].options");
    let items = match options {
        Some(Value::Array(items)) => items,
        Some(_) => return Err(format!("`{name}` must be an array of strings")),
        None => return Err(format!("`{name}` is missing")),
    };
    if items.len() < MIN_OPTIONS {
        return Err(format!(
            "`{name}` holds {} option(s), and a question needs at least {MIN_OPTIONS} that differ",
            items.len()
        ));
    }
    if items.len() > MAX_OPTIONS {
        return Err(format!(
            "`{name}` holds {} options, and a question offers at most {MAX_OPTIONS}. The user can \
             always type an answer of their own, so leave out an option such as \"Other\"",
            items.len()
        ));
    }
    let mut labels: Vec<String> = Vec::with_capacity(items.len());
    for (option, item) in items.iter().enumerate() {
        let label = non_blank(Some(item), &format!("{name}[{option}]"))?;
        if let Some(same) = labels
            .iter()
            .position(|earlier| earlier.trim() == label.trim())
        {
            return Err(format!(
                "`{name}[{option}]` is the same as `{name}[{same}]`, and the options of a \
                 question must differ"
            ));
        }
        labels.push(label);
    }
    Ok(labels)
}

fn invalid_recommendation(index: usize, options: usize) -> String {
    format!(
        "`questions[{index}].recommended_option_index` must be the index of one of its options, a \
         whole number from 0 to {}. Leave it out when you recommend none",
        options - 1
    )
}

fn render(outcome: &Outcome, arguments: &Map<String, Value>) -> Option<String> {
    let Outcome::AskUserQuestion(result) = outcome else {
        return None;
    };
    Some(match &result.result {
        Some(Replied::Success(success)) => {
            answered(&questions(arguments).unwrap_or_default(), &success.answers)
        }
        Some(Replied::Error(error)) if error.message == CANCELLED_BY_USER => CANCELLED.to_owned(),
        Some(Replied::Error(error)) => format!(
            "Error: {}\n\nThe questions got no answer.",
            quoted(error.message.trim_end())
        ),
        None => "The questions returned no result, so they got no answer.".to_owned(),
    })
}

/// What the user made of each question, in the order the model asked them. Answers are matched to
/// the questions by id: the client lists multi-select questions first. An answer to no question of
/// the call, as when the stored arguments no longer parse, follows under its id.
fn answered(questions: &[Question], answers: &[AnswerItem]) -> String {
    let mut replies: Vec<(String, Reply)> = questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let item = answers
                .iter()
                .find(|item| item.question_id == question.question_id);
            (
                format!("{}. {}", index + 1, question.question),
                Reply::of(item),
            )
        })
        .collect();
    replies.extend(
        answers
            .iter()
            .filter(|item| {
                !questions
                    .iter()
                    .any(|question| question.question_id == item.question_id)
            })
            .map(|item| {
                (
                    format!("The question with id {:?}", item.question_id),
                    Reply::of(Some(item)),
                )
            }),
    );
    if replies.is_empty() {
        return "The result holds no answers.".to_owned();
    }
    if replies
        .iter()
        .all(|(_, reply)| matches!(reply, Reply::Skipped))
    {
        return ALL_SKIPPED.to_owned();
    }
    let blocks: Vec<String> = replies
        .iter()
        .map(|(question, reply)| format!("{question}\n{}", reply.text()))
        .collect();
    let mut text = format!("The user's answers:\n\n{}", blocks.join("\n\n"));
    if replies
        .iter()
        .any(|(_, reply)| !matches!(reply, Reply::Answered { .. }))
    {
        text.push_str("\n\n");
        text.push_str(SOME_UNANSWERED);
    }
    text
}

/// What the user made of one question.
enum Reply<'a> {
    /// The options chosen, by their labels, and the answer typed in the user's own words.
    Answered {
        chosen: &'a [String],
        own: &'a str,
    },
    Skipped,
    /// The result holds no answer to the question.
    Missing,
}

impl<'a> Reply<'a> {
    fn of(item: Option<&'a AnswerItem>) -> Self {
        let Some(item) = item else {
            return Reply::Missing;
        };
        match &item.answer {
            Some(Answer::MultipleChoice(choice))
                if !choice.selected_options.is_empty() || !choice.other_text.trim().is_empty() =>
            {
                Reply::Answered {
                    chosen: &choice.selected_options,
                    own: choice.other_text.trim(),
                }
            }
            // The client reads an answer that chose and typed nothing, or that holds no answer,
            // as skipped.
            Some(Answer::MultipleChoice(_) | Answer::Skipped(())) | None => Reply::Skipped,
        }
    }

    fn text(&self) -> String {
        match self {
            Reply::Answered { chosen, own } => {
                let mut lines = Vec::new();
                if !chosen.is_empty() {
                    let chosen: Vec<String> =
                        chosen.iter().map(|label| format!("{label:?}")).collect();
                    lines.push(format!("Chose: {}", chosen.join(", ")));
                }
                if !own.is_empty() {
                    lines.push(format!("Their own answer: {own:?}"));
                }
                lines.join("\n")
            }
            Reply::Skipped => "Skipped.".to_owned(),
            Reply::Missing => "The result holds no answer to this question.".to_owned(),
        }
    }
}

/// A call without a result never got its answers back, whether the user saw the questions or not.
fn no_result(_: &Map<String, Value>) -> String {
    "No answer to these questions reached you: the call was cancelled or lost before it \
     returned, for example because the response broke off or the app restarted. If you still \
     need the answers, you may ask again."
        .to_owned()
}

#[cfg(test)]
#[path = "ask_user_question_tests.rs"]
mod tests;
