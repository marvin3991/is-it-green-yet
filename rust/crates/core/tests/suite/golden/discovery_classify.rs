use iigy_core::discovery::{
    DiscoveryOptions, SkipReason, WorkflowCounts, classify, needs_collaborator_list, skip_reason_text_in,
};
use iigy_core::localization::AppLanguage::{English, TraditionalChinese};
use iigy_core::models::{RepoCategory, RepoInfo, RepoOverride};
use serde_json::{Value, json};

use super::logic_samples::{compare, flag, maybe_at, maybe_list, now, repo, small, text};

fn read_category(value: &Value) -> RepoCategory {
    match text(value) {
        "Own" => RepoCategory::Own,
        "Organization" => RepoCategory::Organization,
        "Collaborator" => RepoCategory::Collaborator,
        other => panic!("{other}"),
    }
}

#[test]
fn repo的分類與略過原因相同() {
    let mut differences = Vec::new();
    for line in super::lines("discovery_classify") {
        if !line["reason"].is_null() {
            let reason = SkipReason::ALL.into_iter().find(|reason| reason.name() == text(&line["reason"])).unwrap();
            let texts = [TraditionalChinese, English].map(|language| skip_reason_text_in(reason, language));
            compare(&mut differences, &line, "texts", &line["texts"], &json!(texts));
            continue;
        }

        let fields = &line["repo"];
        let repo = RepoInfo {
            is_archived: flag(&fields[0]),
            is_disabled: flag(&fields[1]),
            is_fork: flag(&fields[2]),
            category: read_category(&fields[3]),
            pushed_at: maybe_at(&fields[4]),
            ..repo()
        };
        let choice = RepoOverride { muted: flag(&line["choice"][0]), force_included: flag(&line["choice"][1]) };
        let options = DiscoveryOptions {
            include_forks: flag(&line["options"][0]),
            include_collaborators: flag(&line["options"][1]),
        };
        let workflows = maybe_list(&line["workflows"])
            .map(|counts| WorkflowCounts { total: small(&counts[0]), active: small(&counts[1]) });

        let result = classify(&repo, choice, options, maybe_at(&line["latestRun"]), workflows, now());

        let written = json!([result.repo_id, result.monitored, result.reason.name(), result.can_force_include]);
        compare(&mut differences, &line, "result", &line["result"], &written);
        let needs_list = needs_collaborator_list(options, [(&repo, choice)]);
        compare(&mut differences, &line, "needsList", &line["needsList"], &json!(needs_list));
    }
    super::assert_same("discovery_classify", &differences);
}
