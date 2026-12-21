use super::review::{MD, TOML};
use super::{Driver, commit, fs};
use serde_json::json;

const CHARTER: &str = "# Constitution\n\n## C1: Tests ship with code\n\nEvery change adds or updates a test.\n\n## C2: Docs stay current\n\n- **Applies to**: `docs/`, `README.md`\n\nUser-visible changes update the manual.\n";

fn charter(d: &Driver, raw: &str) {
    let file = d.repo.root.join(".forge/constitution.md");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, raw).unwrap();
    commit(&d.repo.root);
}

fn answered(answers: &str) -> String {
    MD.replace(
        "## Tasks",
        &format!("## Constitution check\n\n{answers}\n## Tasks"),
    )
}

fn findings(check: &serde_json::Value) -> Vec<(String, String)> {
    check["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["code"] == "constitution")
        .map(|f| {
            (
                f["severity"].as_str().unwrap().into(),
                f["message"].as_str().unwrap().into(),
            )
        })
        .collect()
}

#[test]
fn markdown_plans_answer_each_applicable_article() {
    // No answers at all: one error that lists what to answer. C2 covers
    // other paths than the plan's, so only C1 is due.
    let d = Driver::new("1", None);
    charter(&d, CHARTER);
    d.draft_md(MD);
    let check = d.repo.run(&["validate", "demo"]);
    assert_eq!(check["verdict"], "errors", "{check}");
    assert_eq!(
        findings(&check),
        [(
            "error".into(),
            "missing ## Constitution check; answer C1".into()
        )]
    );

    // An exception is a warning, so approval needs a human acknowledgement;
    // an unknown article is an error.
    let d = Driver::new("1", None);
    charter(&d, CHARTER);
    d.draft_md(&answered("- C1: exception — spike only\n- C7: complies\n"));
    let check = d.repo.run(&["validate", "demo"]);
    assert_eq!(
        findings(&check),
        [
            ("warning".into(), "C1: exception — spike only".into()),
            (
                "error".into(),
                "C7: no such article in .forge/constitution.md".into()
            ),
        ]
    );

    // Without a constitution the section only earns a warning.
    let d = Driver::new("1", None);
    d.draft_md(&answered("- C1: complies\n"));
    let check = d.repo.run(&["validate", "demo"]);
    assert_eq!(check["verdict"], "warnings", "{check}");
    assert!(check.get("constitution").is_none(), "{check}");
}

#[test]
fn validation_pins_the_constitution_and_packets_carry_the_articles() {
    let d = Driver::new("1", None);
    charter(&d, CHARTER);
    let shown = d.repo.run(&["constitution"]);
    let sha = shown["constitution"]["sha256"].as_str().unwrap().to_owned();
    assert_eq!(
        shown["constitution"]["articles"][1]["applies"],
        json!(["docs", "README.md"])
    );
    let first = d.approve_md(&answered("- C1: complies — T1 runs the fresh test\n"));
    let report = fs::read_to_string(d.repo.dir().join("validation.md")).unwrap();
    assert!(
        report.contains(&format!("Constitution SHA-256: `{sha}`")),
        "{report}"
    );
    let request = &first["requests"][0];
    assert_eq!(request["request"], "implement", "{first}");
    assert_eq!(
        request["constitution"],
        json!([{
            "id": "C1",
            "title": "Tests ship with code",
            "text": "Every change adds or updates a test.",
            "answer": "complies — T1 runs the fresh test"
        }])
    );
}

#[test]
fn a_changed_constitution_makes_the_validation_stale() {
    let d = Driver::new("1", None);
    charter(&d, CHARTER);
    let base = d.draft_md(&answered("- C1: complies\n"));
    let check = d.repo.run(&["validate", "demo", "--apply"]);
    assert_eq!(check["verdict"], "ok", "{check}");
    assert_eq!(check["constitution"]["file"], ".forge/constitution.md");
    commit(&d.repo.root);
    let digest = check["digest"].as_str().unwrap();
    let args = [
        "approve", "demo", "--digest", digest, "--base", &base, "--by", "owner",
    ];
    charter(&d, &CHARTER.replace("adds or updates", "adds"));
    assert_eq!(d.repo.run(&["validate", "demo"])["stale"], true);
    d.repo.fails(&args, "stale");
    charter(&d, CHARTER);
    assert_eq!(d.repo.run(&["validate", "demo"])["stale"], false);
    d.repo.run(&args);
}

#[test]
fn native_plans_answer_the_constitution_before_publication() {
    let d = Driver::new("1", Some("[checks]\ndocs = ['true']"));
    charter(&d, CHARTER);
    fs::create_dir_all(d.repo.dir()).unwrap();
    let plan = d.repo.dir().join("plan.toml");
    fs::write(&plan, TOML).unwrap();
    // README.md is in C2's scope, so both articles are due.
    d.repo.fails(&["plan", "demo"], "C1: not answered");
    let answers = "[constitution]\nC1 = \"not applicable — documentation only\"\nC2 = \"complies — T1 is the manual\"\n";
    fs::write(
        &plan,
        TOML.replace("[[task]]", &format!("{answers}[[task]]")),
    )
    .unwrap();
    let first = d.start(&fs::read_to_string(&plan).unwrap());
    let articles = &first["requests"][0]["constitution"];
    assert_eq!(
        articles[0]["answer"], "not applicable — documentation only",
        "{first}"
    );
    assert_eq!(articles[1]["id"], "C2", "{first}");
    assert_eq!(
        d.repo.run(&["plan", "show", "demo"])["plan"]["constitution"]["C2"],
        "complies — T1 is the manual"
    );
    let handoff = d
        .repo
        .run(&["handoff", "demo", "T1", "--role", "implementer"]);
    assert_eq!(handoff["tasks"][0]["constitution"], *articles, "{handoff}");
}

#[test]
fn malformed_constitutions_block_validation_and_show() {
    let d = Driver::new("1", None);
    charter(&d, "# Constitution\n\nNo articles yet.\n");
    d.repo.fails(&["constitution"], "no articles");
    d.draft_md(&answered("- C1: complies\n"));
    let check = d.repo.run(&["validate", "demo"]);
    assert_eq!(check["verdict"], "errors", "{check}");
    let rows = findings(&check);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].1.contains("no articles"), "{rows:?}");
}
