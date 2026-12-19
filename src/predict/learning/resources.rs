//! Keep the current edit and up to three previous tracked edits in this task. Prepare only opaque
//! references. The preview rechecks both the index and content before display.
use super::*;
pub(super) fn rank(
    prior: &V,
    action: &str,
    current: &V,
    edits: &V,
    t: i64,
    refs: &mut Vec<V>,
    scores: &mut V,
) -> V {
    let live = age(t, &prior["at"], 300);
    if action != "edit" {
        return if live { prior.clone() } else { V::Null };
    }
    if arr(edits).len() != 1 || !current[0].is_string() || !current[1].is_string() {
        return V::Null;
    }
    let mut recent = vec![current.clone()];
    if live {
        if prior["source"] != current[0] {
            let key = s(&current[0]);
            scores["different_file"] = json!([
                has(&prior["rank"], key),
                arr(&prior["recent"]).iter().any(|r| r[0] == key)
            ]);
        }
        for r in arr(&prior["recent"]) {
            if r[0] == current[0] {
                continue;
            }
            if refs.len() < 3 && !refs.iter().any(|x| x[0] == r[0]) {
                refs.push(r.clone())
            }
            if recent.len() < 4 {
                recent.push(r.clone())
            }
        }
    }
    let rank: Vec<_> = refs.iter().map(|r| &r[0]).collect();
    json!({"at":t,"source":current[0],"rank":rank,"recent":recent})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prioritize_direct_refs_and_score_only_different_files() {
        let mut state = V::Null;
        for (t, key) in ["a", "b", "a", "a", "c", "d", "e"].iter().enumerate() {
            let mut refs = vec![json!(["test", "digest"])];
            let mut scores = json!({});
            state = rank(
                &state,
                "edit",
                &json!([key, "digest"]),
                &json!([key]),
                t as i64,
                &mut refs,
                &mut scores,
            );
            assert_eq!(refs[0][0], "test");
            assert!(refs.len() <= 3 && refs.iter().all(|r| r[0] != *key));
            assert!(arr(&state["recent"]).len() <= 4);
            if t == 2 {
                assert_eq!(scores["different_file"], json!([true, true]));
            }
            if t == 3 {
                assert!(scores["different_file"].is_null());
            }
        }
        let mut scores = json!({});
        let mut refs = vec![];
        rank(
            &state,
            "edit",
            &json!(["a", "d"]),
            &json!(["a"]),
            307,
            &mut refs,
            &mut scores,
        );
        assert!(refs.is_empty() && scores["different_file"].is_null());
        assert!(
            rank(
                &state,
                "edit",
                &V::Null,
                &json!(["a", "b"]),
                7,
                &mut refs,
                &mut scores
            )
            .is_null()
        );
    }
}
