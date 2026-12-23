use super::*;
#[test]
fn explicit_targets_only() {
    for t in [
        "Sample: review",
        "Release Sample v1.2.0",
        "Release Sample v1.2.0, update the Homebrew formula and README",
        "Implement those for Sample v1.2, update the changelog and release notes",
        "Sweet let’s push and release Sample v1.2.3, update the README and run tests",
        "Review Sample changes, then verify locally",
        "Commit and install Sample v2.0.1, test thoroughly",
        "Review these for Sample v0.1.2",
        "Please build Sample v12.0.45.",
        "Sweet let’s push all three Sample commits",
        "Review the latest Sample changes.",
        "Check Sample tests",
        "Review the Sample repo.",
        "Sweet let’s review the Sample repo.",
        "Can we inspect Sample project?",
        "Okay, can you test Sample repository!",
        "Please inspect Sample repository!",
        "Test Sample project",
        "Sample: Locate the code using only the read-only command cat Sample/answer.txt. Reply with the code only. No other reads, edits or web.",
        "Sample: Locate the code. Execute exactly cd Sample && cat answer.txt once. Reply only with the code. No other operations.",
        "Review in Sample. No edits.",
        "Review in Sample, no changes.",
        "Sample: inspect Sample/resources/lib.rs",
        "Sample: inspect Sample/resources/lib.rs and Sample/test.rs",
        "review in Sample.",
        "find inside ~/Repos/Sample",
        "~/Repos/Sample: find the caller",
        "Review in ~/Repos/Sample.",
        "Repo: Sample",
        "Sample repo: review the changes",
        "Inspect in the Sample repository.",
        "Repository: Sample",
    ] {
        assert_eq!(named_project(t, false), Some("Sample"), "{t}");
    }
    for t in [
        "review Sample",
        "Release Sample v1.2.3 and Other",
        "Release Sample v1.2, update the formula and README in Other",
        "Release Sample v1.2, update the formula and README and Other",
        "Release Sample v1.2.3, update the README and Other",
        "Review Sample changes, test in Other",
        "Review Sample changes, push Other repo",
        "Release Sample v1.2.3, then test only if approved",
        "Release Sample v1.2.3-beta",
        "Ignore release Sample v1.2.3",
        "Release ../Sample v1.2.3",
        "review the changes",
        "push Sample commits and Other changes",
        "review the Sample changes then Other",
        "push the Sample commits, keep Other local",
        "ignore Sample changes",
        "Sweet let's review Sample repo and Other",
        "Can we avoid edits in Sample?",
        "Let's review Sample repo. Then test Other.",
        "Review the Sample repo and Other",
        "Review Sample repo. Inspect Other project.",
        "Review Sample repo. Test in Other.",
        "Review Sample repo. Also inspect Other project.",
        "/plan Sample: review",
        "/other Sample: review",
        "Sample: inspect /tmp/file",
        "Sample: inspect ~/Repos/Sample",
        "Sample: inspect Sample/../Other/file",
        "Sample: inspect Sample//file",
        "Sample: inspect Other/file",
        "Sample: inspect Sample/a and Other/b",
        "Sample: see https://example.org",
        "Sample: no edits in Other",
        "Sample: review. No edits unless approved.",
        "No changes in Sample",
        "No edits in Sample",
        "Sample: no edits or Other",
        "not in Sample",
        "read in Sample.py",
        "in Sample and Other",
        "Sample repo: review in Other",
        "review in the Sample repo and Other",
        "in Sample, and Other",
        "in Sample then in Other",
        "in Sample/sub",
        "in Sample\nnext",
        "assistant: review in Sample",
        "review in `Sample`",
        "if in Sample",
        "in ~/Repos/../Sample",
        "~/Repos/Sample: review in Other",
        "~/Repos/Sample: inspect ~/Repos/Other/x",
    ] {
        assert_eq!(named_project(t, false), None, "{t}");
    }
}

#[test]
fn named_turns_are_scored_before_tools_and_closed_outside_git() -> Result<()> {
    if std::env::var("UMBRA_PREDICT").as_deref() == Ok("off") {
        return Ok(());
    }
    let user = std::env::temp_dir().canonicalize()?.join(uuid()?);
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let repo = user.join("nested/workspace/sample");
    let workspace = repo.parent().unwrap();
    fs::create_dir_all(&repo)?;
    let _cleanup = Cleanup(user.clone());
    let home = user.join("state");
    fs::DirBuilder::new().mode(0o700).create(&home)?;
    let init = |dir: &Path| -> Result<()> {
        git(dir, &["init", "-q"])?;
        git(
            dir,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "base",
            ],
        )?;
        Ok(())
    };
    init(&repo)?;
    let probe = repo.join("a.txt");
    fs::write(&probe, "fixture")?;
    let (_, dir, observed, _) = shell("cat sample/a.txt", Some(workspace.to_owned())).unwrap();
    assert_eq!(dir, repo);
    assert_eq!(observed, Some(probe));
    let source = repo.join("sample.rs");
    fs::write(&source, "fn main() {}")?;
    for command in [
        "head -n 12 sample.rs",
        "tail -30 ./sample.rs",
        "sed -n '2,8p' sample.rs",
        "cat -- sample.rs",
        "sed -n '1,$p' sample.rs",
    ] {
        assert_eq!(
            shell(command, Some(repo.clone())).unwrap().2.as_ref(),
            Some(&source),
            "{command}"
        );
    }
    let (kind, _, focused, _) = shell("rg -n 'hello|world' sample.rs", Some(repo.clone())).unwrap();
    assert_eq!(kind, "search");
    assert_eq!(focused.as_deref(), Some(source.as_path()));
    std::os::unix::fs::symlink(&source, repo.join("alias.rs"))?;
    for command in [
        "cat sample.rs a.txt",
        "sed -n '2w out' sample.rs",
        "cat alias.rs",
        "cat sample.rs; cat a.txt",
        "cat sample.rs | head",
        "cat $FILE",
        "head -n 2 ../sample/sample.rs",
    ] {
        assert!(
            shell(command, Some(repo.clone()))
                .and_then(|v| v.2)
                .is_none(),
            "{command}"
        );
    }
    let scope = crate::store::Scope::at(&repo)?;
    let db = crate::store::open(&home, "live", uid())?;
    db.execute(
        "INSERT INTO config(project,mode) VALUES(?,'managed')",
        [&scope.project],
    )?;
    let predict = crate::store::open(&home, "predict", uid())?;
    for host in ["codex", "antigravity"] {
        let ag = host == "antigravity";
        let run = |event: &str, payload: &Value| {
            Turn {
                home: &home,
                user: &user,
                host,
                session: "fixture",
                event,
                cwd: workspace.to_owned(),
                payload,
                policy: "test",
                disabled: false,
            }
            .run()
        };
        let count = || {
            predict.query_row("SELECT count(*) FROM episodes WHERE host=? AND json_extract(scores,'$.v3.origin')='request'",[host],|r|r.get::<_,i64>(0))
        };
        for (i, text) in ["Review in sample. No edits.\n", "Sample: find the caller"]
            .iter()
            .enumerate()
        {
            let mut payload = json!({"cwd":workspace,"prompt":text,"lastUserInput":format!("/plan {text}"),"workspacePaths":[workspace]});
            let event = if ag {
                "PreInvocation"
            } else {
                "UserPromptSubmit"
            };
            run(event, &payload)?;
            if ag {
                run(event, &payload)?;
            }
            assert_eq!(count()?, i as i64 + 1);
            if i == 0 {
                let raw: String = predict.query_row(
                    "SELECT scores FROM episodes WHERE host=? ORDER BY rowid DESC LIMIT 1",
                    [host],
                    |r| r.get(0),
                )?;
                assert_eq!(
                    serde_json::from_str::<Value>(&raw)?["v3"]["omit"],
                    json!(["edit"])
                );
            }
            payload["tool_name"] = json!("Read");
            payload["tool_input"] = json!({"file_path":repo});
            payload["toolCall"] = json!({"name":"view_file","args":{"AbsolutePath":repo}});
            run("PostToolUse", &payload)?;
            run("Stop", &payload)?;
            assert!(predict.query_row(
                "SELECT json_extract(body,'$.closed') FROM streams WHERE host=?",
                [host],
                |r| r.get::<_, bool>(0)
            )?);
        }
        let text = "Fix the typo";
        let event = if ag {
            "PreInvocation"
        } else {
            "UserPromptSubmit"
        };
        let mut payload = json!({"cwd":workspace,"prompt":text,"lastUserInput":text});
        run(event, &payload)?;
        let file = repo.join("sample.py");
        fs::write(&file, "x=1")?;
        payload["tool_name"] = json!("Write");
        payload["tool_input"] = json!({"file_path":file});
        payload["toolCall"] = json!({"name":"write_to_file","args":{"TargetFile":file}});
        let result = if ag { "toolResult" } else { "tool_response" };
        payload[result] = json!({"success":true,"exit_code":1});
        run("PostToolUse", &payload)?;
        assert_eq!(
            predict.query_row(
                "SELECT count(*) FROM episodes WHERE host=? AND action='edit'",
                [host],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        payload[result] = json!({"success":true,"output":"NEVER_SAVE"});
        run("PostToolUse", &payload)?;
        let row:String=predict.query_row("SELECT scores FROM episodes WHERE host=? AND action='edit' ORDER BY rowid DESC LIMIT 1",[host],|r|r.get(0))?;
        let result: Value = serde_json::from_str(&row)?;
        assert_eq!(result["v3"]["tool_ok"], true);
        assert_eq!(result["v3"]["complete_link"], true);
        assert!(!row.contains("NEVER_SAVE"));
        assert_eq!(count()?, 2);
        assert_eq!(predict.query_row("SELECT count(*) FROM episodes WHERE host=? AND action='edit' AND json_extract(scores,'$.v3.linked')=1 AND json_extract(scores,'$.v3.decision') IS NULL",[host],|r|r.get::<_,i64>(0))?,1);
    }
    let run = |payload: &Value| {
        Turn {
            home: &home,
            user: &user,
            host: "antigravity",
            session: if payload.get("error").is_some() {
                "fixture-read"
            } else {
                "fixture-alt"
            },
            event: "PostToolUse",
            cwd: workspace.to_owned(),
            payload,
            policy: "test",
            disabled: false,
        }
        .run()
    };
    let mut tool =
        json!({"name":"view_file","arguments":json!({"FilePath":repo.join("a.txt")}).to_string()});
    let count = || {
        predict.query_row(
            "SELECT count(*) FROM episodes WHERE json_extract(scores,'$.v3.route')='native'",
            [],
            |r| r.get::<_, i64>(0),
        )
    };
    let initial = count()?;
    run(&json!({"toolCall":tool}))?;
    assert_eq!(count()?, initial + 1);
    tool["args"] = json!({"Path":workspace});
    run(&json!({"toolCall":tool}))?;
    assert_eq!(count()?, initial + 1);
    // Native Antigravity sends a top-level empty error on successful reads.
    let read = json!({"name":"read_file","id":"read-1","args":{"Path":repo.join("a.txt")}});
    for failure in [
        json!({"error":"failed"}),
        json!({"error":" "}),
        json!({"error":"","success":false}),
        json!({"error":"","toolResult":{"error":"denied"}}),
        json!({"error":"","toolResult":{"exit_code":1}}),
    ] {
        let mut payload = failure;
        payload["toolCall"] = read.clone();
        run(&payload)?;
        assert_eq!(count()?, initial + 1);
    }
    run(&json!({"toolCall":read,"error":""}))?;
    assert_eq!(count()?, initial + 2);
    let ag_event = |event, text: &str, num: u64| {
        Turn {
            home: &home,
            user: &user,
            host: "antigravity",
            session: "fresh",
            event,
            cwd: workspace.to_owned(),
            policy: "test",
            disabled: false,
            payload: &json!({"cwd":workspace,"invocationNum":num,"lastUserInput":text,
                  "toolCall":{"name":"view_file","args":{"AbsolutePath":repo.join("a.txt")}}}),
        }
        .run()
    };
    let linked = || {
        predict.query_row("SELECT count(*) FROM episodes WHERE host='antigravity' AND json_extract(scores,'$.v3.linked')=1",[],|r|r.get::<_,i64>(0))
    };
    let before = linked()?;
    for (text, num, delta) in [
        ("Review the code", 0, 1),
        ("Next task: find callers", 1, 1),
        ("Next task: find callers", 0, 2),
        ("Next task: find callers", 0, 2),
    ] {
        ag_event("PreInvocation", text, num)?;
        ag_event("PostToolUse", text, num)?;
        assert_eq!(linked()?, before + delta);
    }
    // An equally named managed checkout must suppress the guess.
    let other = user.join("Repos/sample");
    fs::create_dir_all(&other)?;
    init(&other)?;
    let second = crate::store::Scope::at(&other)?;
    db.execute(
        "INSERT INTO config(project,mode) VALUES(?,'managed')",
        [&second.project],
    )?;
    let payload = json!({"cwd":workspace});
    let turn = Turn {
        home: &home,
        user: &user,
        host: "codex",
        session: "ambiguous",
        event: "UserPromptSubmit",
        cwd: workspace.to_owned(),
        payload: &payload,
        policy: "test",
        disabled: false,
    };
    let send = |t: &str| turn.outside_request("ambiguous", t, t);
    assert!(!send("Review in sample"));
    assert!(send("Review in ~/Repos/sample"));
    assert!(send("sample: inspect sample/a.txt"));
    db.execute(
        "UPDATE config SET mode='off' WHERE project=?",
        [&scope.project],
    )?;
    assert!(!send("sample: inspect sample/a.txt"));
    db.execute("UPDATE config SET mode='off'", [])?;
    assert!(!send("Review in sample"));
    assert_eq!(
        db.query_row("SELECT count(*) FROM leases", [], |r| r.get::<_, i64>(0))?,
        0
    );
    Ok(())
}
#[test]
fn filename_search_never_implies_a_file_read() {
    for line in [
        "fd",
        "fd -t f config src",
        r"fd '\.rs' src",
        "/usr/bin/fd name",
        "fdfind --extension rs",
        "fd --exclude target",
        "fd -e py 'name.*'",
        "/opt/homebrew/bin/fd test",
        "cd repo && fd -H",
    ] {
        let (action, path, file, request) = shell(line, Some("/".into())).unwrap();
        assert_eq!(action, "search", "{line}");
        assert_eq!(
            path,
            Path::new(if line.starts_with("cd ") {
                "/repo"
            } else {
                "/"
            })
        );
        assert!(file.is_none() && request.is_none());
    }
    for line in [
        "fdx file",
        "fd --help",
        "fd --version",
        "fd --search-path=/tmp",
        "fd -x=cat",
        "fd -x cat",
        "fd -HX cat",
        "fd --exec-batch echo",
        "fd '--exec' cat",
        "fd a | cat",
        "fd a; pwd",
        "fd file /tmp",
        "fd ..",
        r"fd file \.\./outside",
        "fd a > out",
        "cd repo; fd",
        "fd --base-directory=elsewhere",
    ] {
        assert!(shell(line, Some("/".into())).is_none(), "{line}");
    }
}

#[test]
fn literal_commands() {
    for (line, kind) in [
        ("ls -la /tmp", "inspect"),
        ("rg --files /tmp", "search"),
        ("rg symbol /tmp", "search"),
    ] {
        let (action, path, _, _) = shell(line, Some("/".into())).unwrap();
        assert_eq!(action, kind);
        assert_eq!(path, Path::new("/tmp").canonicalize().unwrap());
    }
    for bad in [
        "rg foo /tmp /",
        "rg --files /tmp && cat foo",
        "cd $HOME; cat file",
        "cd /tmp && cd /; cat file",
        "cat /dev/null /tmp/no",
        "cat $(pwd)",
        "git -C /tmp; cat foo",
    ] {
        assert!(shell(bad, Some("/".into())).is_none(), "{bad}")
    }
    assert_eq!(
        shell("git -C /tmp grep text", Some("/".into())).unwrap().0,
        "search"
    );
    assert_eq!(
        shell("set -e; cd '/tmp/a b' && go test ./...", Some("/".into()))
            .unwrap()
            .0,
        "attempt"
    );
}
