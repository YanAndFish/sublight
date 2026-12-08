use api::ask_user_question::question::QuestionType;
use api::ask_user_question::{MultipleChoice, Question};
use api::ask_user_question_result::answer_item::{Answer, MultipleChoiceAnswer};
use api::ask_user_question_result::{AnswerItem, Error, Result as Replied, Success};
use api::message::tool_call::Tool as Action;
use api::message::tool_call_result::Result as Outcome;
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::{ALL_SKIPPED, CANCELLED, SOME_UNANSWERED, TOOL};

fn object(arguments: Value) -> Map<String, Value> {
    let Value::Object(arguments) = arguments else {
        panic!("the test passes an object");
    };
    arguments
}

fn parsed(arguments: Value) -> Result<Vec<Question>, String> {
    match (TOOL.parse)(&object(arguments))? {
        Action::AskUserQuestion(ask) => Ok(ask.questions),
        other => panic!("expected AskUserQuestion, got {other:?}"),
    }
}

/// One single-select question with a recommendation, then one multi-select question without.
fn two_questions() -> Map<String, Value> {
    object(json!({
        "questions": [
            {
                "question": "Which database?",
                "options": ["PostgreSQL", "SQLite"],
                "recommended_option_index": 1
            },
            {
                "question": "Which features?",
                "options": ["Search", "Export", "Audit log"],
                "multi_select": true
            }
        ]
    }))
}

fn chose(question_id: &str, options: &[&str], own: &str) -> AnswerItem {
    AnswerItem {
        question_id: question_id.to_owned(),
        answer: Some(Answer::MultipleChoice(MultipleChoiceAnswer {
            selected_options: options.iter().map(|option| (*option).to_owned()).collect(),
            other_text: own.to_owned(),
        })),
    }
}

fn skipped(question_id: &str) -> AnswerItem {
    AnswerItem {
        question_id: question_id.to_owned(),
        answer: Some(Answer::Skipped(())),
    }
}

fn replied(result: Option<Replied>) -> Outcome {
    Outcome::AskUserQuestion(api::AskUserQuestionResult { result })
}

fn answers(answers: Vec<AnswerItem>) -> Outcome {
    replied(Some(Replied::Success(Success { answers })))
}

fn text(outcome: &Outcome, arguments: &Map<String, Value>) -> String {
    (TOOL.render)(outcome, arguments).expect("a result of this tool")
}

#[test]
fn the_model_sees_questions_with_options_and_an_optional_multi_select_and_recommendation() {
    assert_eq!(TOOL.name, "ask_user_question");
    assert_eq!(TOOL.declared_as, api::ToolType::AskUserQuestion);
    let schema = (TOOL.parameters)();
    assert_eq!(schema["required"], json!(["questions"]));
    let questions = &schema["properties"]["questions"];
    assert_eq!(questions["maxItems"], 5);
    assert_eq!(
        questions["items"]["required"],
        json!(["question", "options"])
    );
    let options = &questions["items"]["properties"]["options"];
    assert_eq!(
        (options["minItems"].clone(), options["maxItems"].clone()),
        (json!(2), json!(8))
    );
    assert!(
        !questions["items"]["properties"]
            .as_object()
            .unwrap()
            .contains_key("supports_other"),
        "the user can always answer in their own words, so the model has no say in it"
    );
}

#[test]
fn a_call_becomes_multiple_choice_questions_with_ids_by_position_and_room_for_an_own_answer() {
    let questions = parsed(Value::Object(two_questions())).unwrap();

    let multiple_choice = |options: &[&str], recommended, is_multiselect| {
        Some(QuestionType::MultipleChoice(MultipleChoice {
            options: options
                .iter()
                .map(|label| api::ask_user_question::Option {
                    label: (*label).to_owned(),
                })
                .collect(),
            recommended_option_index: recommended,
            is_multiselect,
            supports_other: true,
        }))
    };
    assert_eq!(
        questions,
        [
            Question {
                question_id: "q1".to_owned(),
                question: "Which database?".to_owned(),
                question_type: multiple_choice(&["PostgreSQL", "SQLite"], 1, false),
            },
            Question {
                question_id: "q2".to_owned(),
                question: "Which features?".to_owned(),
                question_type: multiple_choice(&["Search", "Export", "Audit log"], -1, true),
            },
        ],
        "no recommendation goes out as -1: the protocol's default 0 would recommend the first \
         option"
    );
    assert_eq!(
        parsed(Value::Object(two_questions())).unwrap(),
        questions,
        "the same arguments give the same ids"
    );
    let nulls = parsed(json!({ "questions": [{
        "question": "Which?", "options": ["a", "b"], "multi_select": null,
        "recommended_option_index": null
    }] }))
    .unwrap();
    assert_eq!(
        nulls[0].question_type,
        multiple_choice(&["a", "b"], -1, false)
    );
}

#[test]
fn malformed_arguments_say_what_is_wrong() {
    let question = |member: &str, value: Value| {
        let mut question = json!({ "question": "Which?", "options": ["a", "b"] });
        question[member] = value;
        json!({ "questions": [question] })
    };
    let cases = [
        (json!({}), "`questions` is missing"),
        (
            json!({ "questions": [] }),
            "`questions` must be an array with at least one question",
        ),
        (
            json!({ "questions": "Which?" }),
            "`questions` must be an array with at least one question",
        ),
        (
            json!({ "questions": [{ "question": "Which?", "options": ["a", "b"] }], "title": "x" }),
            "`title` is not an argument of this tool, which takes only `questions`",
        ),
        (
            json!({ "questions": ["Which?"] }),
            "`questions[0]` must be an object with `question` and `options`",
        ),
        (
            question("header", json!("x")),
            "`questions[0].header` is not a member of a question, which has only `question`, \
             `options`, `multi_select` and `recommended_option_index`",
        ),
        (
            json!({ "questions": [{ "options": ["a", "b"] }] }),
            "`questions[0].question` is missing",
        ),
        (
            question("question", json!(" \n")),
            "`questions[0].question` must be a non-empty string",
        ),
        (
            json!({ "questions": [{ "question": "Which?" }] }),
            "`questions[0].options` is missing",
        ),
        (
            question("options", json!("a, b")),
            "`questions[0].options` must be an array of strings",
        ),
        (
            question("options", json!(["a", 2])),
            "`questions[0].options[1]` must be a non-empty string",
        ),
        (
            question("options", json!(["a", " "])),
            "`questions[0].options[1]` must be a non-empty string",
        ),
        (
            question("multi_select", json!("yes")),
            "`questions[0].multi_select` must be true or false",
        ),
        (
            question("recommended_option_index", json!("1")),
            "`questions[0].recommended_option_index` must be the index of one of its options, a \
             whole number from 0 to 1",
        ),
    ];
    for (arguments, expected) in cases {
        let error = parsed(arguments.clone()).expect_err(&arguments.to_string());
        assert!(error.contains(expected), "{arguments}: {error}");
    }
}

#[test]
fn a_call_asks_up_to_five_questions_of_two_to_eight_options_that_differ() {
    let questions = |count: usize| {
        let question = json!({ "question": "Which?", "options": ["a", "b"] });
        json!({ "questions": vec![question; count] })
    };
    assert_eq!(parsed(questions(5)).unwrap().len(), 5);
    let error = parsed(questions(6)).unwrap_err();
    assert!(
        error.contains("holds 6 questions, and one call asks at most 5"),
        "{error}"
    );

    let options = |options: Vec<String>| json!({ "questions": [{ "question": "Which?", "options": options }] });
    let numbered = |count: usize| (1..=count).map(|n| n.to_string()).collect::<Vec<_>>();
    assert!(parsed(options(numbered(2))).is_ok());
    assert!(parsed(options(numbered(8))).is_ok());
    let error = parsed(options(numbered(1))).unwrap_err();
    assert!(
        error.contains("holds 1 option(s), and a question needs at least 2"),
        "{error}"
    );
    let error = parsed(options(numbered(9))).unwrap_err();
    assert!(
        error.contains("holds 9 options, and a question offers at most 8"),
        "{error}"
    );
    assert!(error.contains("such as \"Other\""), "{error}");

    let error = parsed(options(vec!["Yes".into(), "No".into(), " Yes ".into()])).unwrap_err();
    assert!(
        error.contains("`questions[0].options[2]` is the same as `questions[0].options[0]`"),
        "{error}"
    );
}

#[test]
fn a_recommendation_names_one_of_the_options() {
    let recommending = |index: Value| {
        json!({ "questions": [{
            "question": "Which?", "options": ["a", "b", "c"], "recommended_option_index": index
        }] })
    };
    let recommended = |questions: Vec<Question>| match &questions[0].question_type {
        Some(QuestionType::MultipleChoice(choice)) => choice.recommended_option_index,
        None => panic!("a multiple-choice question"),
    };
    assert_eq!(recommended(parsed(recommending(json!(0))).unwrap()), 0);
    assert_eq!(recommended(parsed(recommending(json!(2))).unwrap()), 2);
    for out_of_range in [json!(3), json!(-1), json!(1.5), json!(u64::MAX)] {
        let error =
            parsed(recommending(out_of_range.clone())).expect_err(&out_of_range.to_string());
        assert!(
            error.contains("must be the index of one of its options, a whole number from 0 to 2"),
            "{out_of_range}: {error}"
        );
    }
}

#[test]
fn answers_read_in_the_order_the_model_asked_whatever_order_they_come_in() {
    // The client lists multi-select questions first, and answers them in that order.
    let outcome = answers(vec![
        chose("q2", &["Search", "Audit log"], "also CSV"),
        chose("q1", &["SQLite"], ""),
    ]);

    assert_eq!(
        text(&outcome, &two_questions()),
        "The user's answers:\n\n\
         1. Which database?\n\
         Chose: \"SQLite\"\n\n\
         2. Which features?\n\
         Chose: \"Search\", \"Audit log\"\n\
         Their own answer: \"also CSV\""
    );
}

#[test]
fn an_own_answer_and_a_skipped_question_read_as_such() {
    let outcome = answers(vec![
        skipped("q2"),
        chose("q1", &[], "  MySQL, \"the old one\"  "),
    ]);

    assert_eq!(
        text(&outcome, &two_questions()),
        format!(
            "The user's answers:\n\n\
             1. Which database?\n\
             Their own answer: \"MySQL, \\\"the old one\\\"\"\n\n\
             2. Which features?\n\
             Skipped.\n\n\
             {SOME_UNANSWERED}"
        )
    );
}

/// The client answers with every question skipped both for the user's "Skip all" and for a profile
/// that skips questions while the conversation approves actions on its own.
#[test]
fn every_question_skipped_says_so_without_claiming_who_skipped_them() {
    let all_skipped = answers(vec![skipped("q2"), skipped("q1")]);
    assert_eq!(text(&all_skipped, &two_questions()), ALL_SKIPPED);
    assert!(ALL_SKIPPED.contains("the user skipped them all, or the app is set to skip"));
    assert!(ALL_SKIPPED.contains("Do not ask them again"));

    let chose_nothing = answers(vec![
        chose("q1", &[], "  "),
        AnswerItem {
            question_id: "q2".to_owned(),
            answer: None,
        },
    ]);
    assert_eq!(
        text(&chose_nothing, &two_questions()),
        ALL_SKIPPED,
        "the client reads an answer with nothing in it as skipped"
    );
}

#[test]
fn a_cancelled_question_was_not_answered_and_is_not_asked_again_right_away() {
    let cancelled = replied(Some(Replied::Error(Error {
        message: "Cancelled by user".to_owned(),
    })));
    assert_eq!(text(&cancelled, &two_questions()), CANCELLED);
    assert!(CANCELLED.contains("cancelled before the user answered"));
    assert!(CANCELLED.contains("Do not ask them again right away"));

    let failed = replied(Some(Replied::Error(Error {
        message: "The questions could not be shown.\n".to_owned(),
    })));
    assert_eq!(
        text(&failed, &two_questions()),
        "Error: The questions could not be shown.\n\nThe questions got no answer."
    );
    assert_eq!(
        text(&replied(None), &two_questions()),
        "The questions returned no result, so they got no answer."
    );
    assert_eq!((TOOL.render)(&Outcome::Cancel(()), &two_questions()), None);
}

#[test]
fn an_answer_to_a_question_the_call_did_not_ask_follows_under_its_id() {
    let outcome = answers(vec![chose("q1", &["SQLite"], ""), chose("q9", &["x"], "")]);

    assert_eq!(
        text(&outcome, &two_questions()),
        format!(
            "The user's answers:\n\n\
             1. Which database?\n\
             Chose: \"SQLite\"\n\n\
             2. Which features?\n\
             The result holds no answer to this question.\n\n\
             The question with id \"q9\"\n\
             Chose: \"x\"\n\n\
             {SOME_UNANSWERED}"
        )
    );
}

#[test]
fn stored_arguments_that_no_longer_parse_leave_the_answers_under_their_ids() {
    let outcome = answers(vec![chose("q2", &["Search"], ""), skipped("q1")]);

    for arguments in [
        Map::new(),
        object(json!({ "questions": [{ "question": "Which?", "options": ["only one"] }] })),
    ] {
        assert_eq!(
            text(&outcome, &arguments),
            format!(
                "The user's answers:\n\n\
                 The question with id \"q2\"\n\
                 Chose: \"Search\"\n\n\
                 The question with id \"q1\"\n\
                 Skipped.\n\n\
                 {SOME_UNANSWERED}"
            )
        );
    }
    assert_eq!(
        text(&answers(vec![skipped("q1")]), &Map::new()),
        ALL_SKIPPED
    );
    assert_eq!(
        text(&answers(Vec::new()), &Map::new()),
        "The result holds no answers."
    );
}
