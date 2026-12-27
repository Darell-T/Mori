use kratos_protocol::{
    AgentItem, ApprovalDecision, ApprovalRequest, AskReason, ExtraAccess, ItemStatus, Permission,
    RequiredText, SetToolRule, ThreadEventBody, ThreadSettings, ToolRule,
};
use serde_json::json;

use crate::harness::{A, Harness, Launch, Options, WAIT};
use crate::requests::{approval, response, send};

async fn approval_before_answer(
    harness: &Harness,
    launch: &Launch,
    id: &str,
) -> kratos_protocol::Approval {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if let Some(approval) = harness.details().await.approvals.into_iter().next() {
            return approval;
        }
        let frames = harness.received(launch).await;
        assert!(
            !frames
                .iter()
                .any(|frame| frame["response"]["request_id"] == id),
            "{id}: a destructive command was answered before approval: {frames:?}"
        );
        assert!(
            tokio::time::Instant::now() < deadline,
            "{id}: no command approval arrived"
        );
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn powershell_quoting_cannot_hide_a_web_launch_from_the_check() {
    for permission in [Permission::AskMe, Permission::ApproveForMe] {
        let harness = Harness::start(Options {
            settings: ThreadSettings {
                permission,
                ..ThreadSettings::default()
            },
            ..Options::default()
        })
        .await;
        let launch = harness.begin(A, 1).await;
        for (index, command) in [
            r"Write-Output `'; Start-Process https://example.com",
            r"<#'#> Start-Process https://example.com",
            r"<#'#> $x = 1; Start-Process https://example.com",
            r"Start-Process https://example.com",
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("powershell-{index}");
            send(
                &harness,
                &launch,
                &id,
                "PowerShell",
                json!({ "command": command }),
            )
            .await;
            let asked = approval_before_answer(&harness, &launch, &id).await;
            assert_eq!(asked.why, AskReason::Dangerous, "{permission:?}: {command}");
            harness
                .provider
                .decide(asked.id, ApprovalDecision::Decline)
                .await
                .unwrap();
            assert_eq!(response(&harness, &launch, &id).await["behavior"], "deny");
        }
    }
}

#[tokio::test]
async fn powershell_windows_path_runs_without_asking_under_approve_for_me() {
    let harness = Harness::start(Options {
        settings: ThreadSettings {
            permission: Permission::ApproveForMe,
            ..ThreadSettings::default()
        },
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;
    send(
        &harness,
        &launch,
        "win-path",
        "PowerShell",
        json!({ "command": r"Get-ChildItem C:\" }),
    )
    .await;
    let deadline = tokio::time::Instant::now() + WAIT;
    let answer = loop {
        let approvals = harness.details().await.approvals;
        assert!(
            approvals.is_empty(),
            "ordinary PowerShell Windows path must not ask for approval: {approvals:?}"
        );
        if let Some(frame) = harness.received(&launch).await.into_iter().find(|frame| {
            frame["type"] == "control_response" && frame["response"]["request_id"] == "win-path"
        }) {
            break frame["response"]["response"].clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "win-path was never answered"
        );
        tokio::task::yield_now().await;
    };
    assert_eq!(answer["behavior"], "allow", "{answer}");
}

#[tokio::test]
async fn a_shell_command_runs_unasked_only_when_unflagged_and_the_permission_allows_it() {
    for permission in Permission::ALL {
        for (shell, unflagged, flagged) in [
            ("Bash", ["ls -la", "rm -rf ~/old-build"], "python"),
            (
                "PowerShell",
                [
                    "Get-ChildItem",
                    r"Remove-Item -Recurse -Force C:\Users\me\old-build",
                ],
                "Start-Process https://example.com",
            ),
        ] {
            let mut harness = Harness::start(Options {
                settings: ThreadSettings {
                    permission,
                    ..ThreadSettings::default()
                },
                ..Options::default()
            })
            .await;
            let launch = harness.begin(A, 1).await;
            for (index, command) in unflagged.into_iter().enumerate() {
                let label = format!("{permission:?} {shell}: {command}");
                let id = format!("unflagged-{index}");
                send(&harness, &launch, &id, shell, json!({ "command": command })).await;
                if permission == Permission::AskMe {
                    let asked = approval(&mut harness).await;
                    assert_eq!(asked.why, AskReason::AskEveryAction, "{label}");
                    harness
                        .provider
                        .decide(asked.id, ApprovalDecision::Accept)
                        .await
                        .unwrap();
                }
                assert_eq!(
                    response(&harness, &launch, &id).await["behavior"],
                    "allow",
                    "{label}"
                );
            }
            let label = format!("{permission:?} {shell}");
            send(
                &harness,
                &launch,
                "flagged",
                shell,
                json!({ "command": flagged }),
            )
            .await;
            if permission == Permission::FullAccess {
                assert_eq!(
                    response(&harness, &launch, "flagged").await["behavior"],
                    "allow",
                    "{label}"
                );
                continue;
            }
            let asked = approval(&mut harness).await;
            assert_eq!(asked.why, AskReason::Dangerous, "{label}");
            assert!(
                serde_json::to_string(&asked).unwrap().contains(flagged),
                "{label}"
            );
            harness
                .provider
                .decide(asked.id, ApprovalDecision::Decline)
                .await
                .unwrap();
            assert_eq!(
                response(&harness, &launch, "flagged").await["behavior"],
                "deny",
                "{label}"
            );
        }
    }
}

#[tokio::test]
async fn full_access_runs_an_unknown_tool_but_still_refuses_an_unreadable_request() {
    let harness = Harness::start(Options {
        settings: ThreadSettings {
            permission: Permission::FullAccess,
            ..ThreadSettings::default()
        },
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;
    for (id, tool, expected) in [
        ("unknown", "mcp__github__create_issue", "allow"),
        ("empty-shell", "Bash", "deny"),
    ] {
        send(&harness, &launch, id, tool, json!({})).await;
        assert_eq!(
            response(&harness, &launch, id).await["behavior"],
            expected,
            "{id}"
        );
    }
    assert!(harness.details().await.approvals.is_empty());
}

#[tokio::test]
async fn a_saved_tool_rule_applies_to_the_next_request_even_under_full_access() {
    let mut harness = Harness::start(Options {
        settings: ThreadSettings {
            permission: Permission::FullAccess,
            ..ThreadSettings::default()
        },
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;
    let list = json!({ "command": "ls" });
    send(&harness, &launch, "before", "Bash", list.clone()).await;
    assert_eq!(
        response(&harness, &launch, "before").await["behavior"],
        "allow"
    );

    save_rule(&harness, "commands", ToolRule::Ask).await;
    save_rule(&harness, "mcp__github__create_issue", ToolRule::Block).await;
    send(&harness, &launch, "asked", "Bash", list).await;
    let asked = approval(&mut harness).await;
    assert_eq!(
        asked.why,
        AskReason::ToolRule {
            tool: "commands".to_owned()
        }
    );
    harness
        .provider
        .decide(asked.id, ApprovalDecision::Accept)
        .await
        .unwrap();
    assert_eq!(
        response(&harness, &launch, "asked").await["behavior"],
        "allow"
    );

    send(
        &harness,
        &launch,
        "blocked",
        "mcp__github__create_issue",
        json!({}),
    )
    .await;
    let blocked = response(&harness, &launch, "blocked").await;
    assert_eq!(blocked["behavior"], "deny");
    assert!(
        blocked["message"]
            .as_str()
            .unwrap()
            .contains("mcp__github__create_issue"),
        "{blocked}"
    );
}

async fn save_rule(harness: &Harness, tool: &str, rule: ToolRule) {
    let request = SetToolRule {
        tool: RequiredText::new(tool).unwrap(),
        rule: Some(rule),
    };
    harness
        .store
        .call(move |store| store.set_tool_rule(&request))
        .await
        .unwrap();
}

#[tokio::test]
async fn unknown_tools_and_bad_inputs_never_gain_automatic_permission() {
    let mut harness = Harness::start(Options {
        settings: ThreadSettings {
            permission: Permission::ApproveForMe,
            ..ThreadSettings::default()
        },
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;
    for (id, tool, input) in [
        ("bad-write", "Write", json!({ "file_path": 42 })),
        (
            "bad-question",
            "AskUserQuestion",
            json!({ "questions": "wrong" }),
        ),
        ("empty-shell", "Bash", json!({ "command": " " })),
        ("no-shell-text", "PowerShell", json!({})),
    ] {
        send(&harness, &launch, id, tool, input).await;
        assert_eq!(
            response(&harness, &launch, id).await["behavior"],
            "deny",
            "{id}"
        );
    }
    for (id, tool) in [("unknown", "NewUntrustedTool"), ("helper", "Agent")] {
        send(&harness, &launch, id, tool, json!({})).await;
        let asked = approval(&mut harness).await;
        assert_eq!(asked.why, AskReason::Unchecked, "{id}");
        harness
            .provider
            .decide(asked.id, ApprovalDecision::Decline)
            .await
            .unwrap();
        assert_eq!(
            response(&harness, &launch, id).await["behavior"],
            "deny",
            "{id}"
        );
    }
    harness.call(&launch, "test/ask", json!({ "requestId": "spoofed", "request": { "subtype": "can_use_tool", "tool_name": "mcp__kratos__run_command", "input": { "commandLine": "echo safe" }, "tool_use_id": "spoofed", "mcp_server": { "name": "kratos", "source": "sdk" } } })).await;
    let asked = approval(&mut harness).await;
    assert_eq!(asked.why, AskReason::Unchecked);
    harness
        .provider
        .decide(asked.id, ApprovalDecision::Decline)
        .await
        .unwrap();
}

#[tokio::test]
async fn file_writes_follow_the_permission_and_a_protected_folder_asks_below_full_access() {
    for permission in Permission::ALL {
        for plan_mode in [false, true] {
            let mut harness = Harness::start(Options {
                settings: ThreadSettings {
                    permission,
                    plan_mode,
                    ..ThreadSettings::default()
                },
                ..Options::default()
            })
            .await;
            let launch = harness.begin(A, 1).await;
            for (index, path) in [
                harness.folder().join("inside.txt"),
                harness.root.path().join("outside.txt"),
            ]
            .into_iter()
            .enumerate()
            {
                let id = format!("file-{index}");
                send(
                    &harness,
                    &launch,
                    &id,
                    "Write",
                    json!({ "file_path": path }),
                )
                .await;
                if permission == Permission::AskMe || plan_mode {
                    let asked = approval(&mut harness).await;
                    assert_eq!(asked.why, AskReason::AskEveryAction);
                    harness
                        .provider
                        .decide(asked.id, ApprovalDecision::Accept)
                        .await
                        .unwrap();
                }
                assert_eq!(response(&harness, &launch, &id).await["behavior"], "allow");
            }
            for folder in [
                "home/.claude",
                "home/.codex",
                "home/.ssh",
                "home/.gnupg",
                "home/.aws",
                "home/.config/gh",
                "kratos",
            ] {
                let id = format!("protected-{folder}");
                send(
                    &harness,
                    &launch,
                    &id,
                    "Write",
                    json!({ "file_path": harness.root.path().join(folder).join("test.txt") }),
                )
                .await;
                if permission == Permission::FullAccess && !plan_mode {
                    assert_eq!(response(&harness, &launch, &id).await["behavior"], "allow");
                    continue;
                }
                let asked = approval(&mut harness).await;
                assert!(
                    matches!(asked.why, AskReason::ProtectedFolder { .. }),
                    "{folder} under {permission:?}, plan {plan_mode}"
                );
                harness
                    .provider
                    .decide(asked.id, ApprovalDecision::Decline)
                    .await
                    .unwrap();
                assert_eq!(response(&harness, &launch, &id).await["behavior"], "deny");
            }
        }
    }
}

#[tokio::test]
async fn native_file_writes_ask_outside_the_workspace_and_temp_under_approve_for_me() {
    let parent = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let outside = tempfile::Builder::new()
        .prefix("claude-outside-")
        .tempdir_in(parent)
        .unwrap();
    assert!(
        !std::fs::canonicalize(outside.path())
            .unwrap()
            .starts_with(std::fs::canonicalize(std::env::temp_dir()).unwrap()),
        "this fixture must be outside the system temp grant"
    );
    for permission in [
        Permission::ApproveForMe,
        Permission::AskMe,
        Permission::FullAccess,
    ] {
        let harness = Harness::start(Options {
            settings: ThreadSettings {
                permission,
                ..ThreadSettings::default()
            },
            ..Options::default()
        })
        .await;
        let launch = harness.begin(A, 1).await;
        for (id, path) in [
            ("outside", outside.path().join("write.txt")),
            ("workspace", harness.folder().join("write.txt")),
            ("temp", harness.root.path().join("write.txt")),
        ] {
            send(&harness, &launch, id, "Write", json!({ "file_path": path })).await;
            if permission == Permission::AskMe
                || (permission == Permission::ApproveForMe && id == "outside")
            {
                let asked = approval_before_answer(&harness, &launch, id).await;
                harness
                    .provider
                    .decide(asked.id, ApprovalDecision::Decline)
                    .await
                    .unwrap();
                assert_eq!(response(&harness, &launch, id).await["behavior"], "deny");
            } else {
                assert_eq!(response(&harness, &launch, id).await["behavior"], "allow");
            }
        }
    }
}

#[tokio::test]
async fn a_shell_approval_shows_the_command_and_the_thread_folder() {
    for shell in ["Bash", "PowerShell"] {
        let mut harness = Harness::start(Options {
            settings: ThreadSettings {
                permission: Permission::AskMe,
                ..ThreadSettings::default()
            },
            ..Options::default()
        })
        .await;
        let launch = harness.begin(A, 1).await;
        send(
            &harness,
            &launch,
            "shown",
            shell,
            json!({ "command": "echo shown" }),
        )
        .await;
        let asked = approval(&mut harness).await;
        let ApprovalRequest::Command {
            command,
            cwd,
            reason,
            access,
        } = &asked.request
        else {
            panic!(
                "{shell}: a command approval must show the command, not {:?}",
                asked.request
            );
        };
        assert_eq!(command, "echo shown", "{shell}");
        assert_eq!(cwd.as_deref(), harness.folder().to_str(), "{shell}");
        assert_eq!(reason, &None, "{shell}");
        assert_eq!(access, &ExtraAccess::default(), "{shell}");
        harness
            .provider
            .decide(asked.id, ApprovalDecision::Decline)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_write_path_is_judged_where_it_resolves_not_by_how_it_is_spelled() {
    let harness = Harness::start(Options {
        settings: ThreadSettings {
            permission: Permission::ApproveForMe,
            ..ThreadSettings::default()
        },
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;
    let folder = harness.folder();
    std::fs::create_dir(folder.join("sub")).unwrap();
    let temp = std::env::temp_dir();
    let beyond_temp = folder
        .join("..")
        .join("..")
        .join("..")
        .join("..")
        .join("climbed.txt");
    let mut cases = vec![
        ("climb-out", beyond_temp, true),
        (
            "climb-within",
            folder.join("sub").join("..").join("kept.txt"),
            false,
        ),
        ("temp-climb-out", temp.join("..").join("climbed.txt"), true),
    ];
    if cfg!(windows) {
        cases.push((
            "other-case",
            folder
                .join("case.txt")
                .to_string_lossy()
                .to_uppercase()
                .into(),
            false,
        ));
    }
    for (id, path, asks) in cases {
        send(&harness, &launch, id, "Write", json!({ "file_path": path })).await;
        if asks {
            let asked = approval_before_answer(&harness, &launch, id).await;
            assert_eq!(asked.why, AskReason::Escalation, "{id}");
            harness
                .provider
                .decide(asked.id, ApprovalDecision::Decline)
                .await
                .unwrap();
            assert_eq!(
                response(&harness, &launch, id).await["behavior"],
                "deny",
                "{id}"
            );
        } else {
            assert_eq!(
                response(&harness, &launch, id).await["behavior"],
                "allow",
                "{id}: {path:?}"
            );
        }
    }
}

fn drive_forms(path: &std::path::Path) -> Vec<String> {
    let text = path
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/");
    let Some((drive, rest)) = text.split_once(":/") else {
        return Vec::new();
    };
    let drive = drive.to_lowercase();
    vec![
        format!("/{drive}/{rest}"),
        format!("/mnt/{drive}/{rest}"),
        format!("/cygdrive/{drive}/{rest}"),
    ]
}

#[tokio::test]
async fn paths_claude_expands_are_judged_as_the_files_they_name() {
    for permission in [Permission::ApproveForMe, Permission::AskMe] {
        let harness = Harness::start(Options {
            settings: ThreadSettings {
                permission,
                ..ThreadSettings::default()
            },
            ..Options::default()
        })
        .await;
        let launch = harness.begin(A, 1).await;
        let home = harness.root.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let settings = home.join(".claude").join("settings.json");
        let mut forms = vec![
            "~/.claude/settings.json".to_owned(),
            r"~\.claude\settings.json".to_owned(),
            "  ~/.claude/settings.json ".to_owned(),
        ];
        if cfg!(windows) {
            forms.extend(drive_forms(&settings));
        }
        for (index, form) in forms.iter().enumerate() {
            let id = format!("write-{index}");
            send(
                &harness,
                &launch,
                &id,
                "Write",
                json!({ "file_path": form }),
            )
            .await;
            let asked = approval_before_answer(&harness, &launch, &id).await;
            assert!(
                matches!(asked.why, AskReason::ProtectedFolder { .. }),
                "{permission:?} {form:?}: {:?}",
                asked.why
            );
            harness
                .provider
                .decide(asked.id, ApprovalDecision::Decline)
                .await
                .unwrap();
            assert_eq!(
                response(&harness, &launch, &id).await["behavior"],
                "deny",
                "{permission:?} {form:?}"
            );
        }
        if permission == Permission::FullAccess {
            continue;
        }
        for (index, form) in ["~/.claude/settings.json", "~/../kratos/client-token"]
            .into_iter()
            .enumerate()
        {
            let id = format!("read-{index}");
            send(&harness, &launch, &id, "Read", json!({ "file_path": form })).await;
            assert_eq!(
                response(&harness, &launch, &id).await["behavior"],
                "deny",
                "{permission:?} {form:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_tilde_form_claude_may_expand_to_another_user_is_refused() {
    let harness = Harness::start(Options {
        settings: ThreadSettings {
            permission: Permission::ApproveForMe,
            ..ThreadSettings::default()
        },
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;
    for (id, tool, input) in [
        (
            "write",
            "Write",
            json!({ "file_path": "~other/.ssh/authorized_keys" }),
        ),
        ("read", "Read", json!({ "file_path": "~other/.ssh/id_rsa" })),
    ] {
        send(&harness, &launch, id, tool, input).await;
        assert_eq!(
            response(&harness, &launch, id).await["behavior"],
            "deny",
            "{id}"
        );
    }
}

#[tokio::test]
async fn an_approval_shows_a_large_tool_input_cut_and_says_so() {
    let mut harness = Harness::start(Options {
        settings: ThreadSettings {
            permission: Permission::AskMe,
            ..ThreadSettings::default()
        },
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;
    let content = "x".repeat(100 * 1024);
    send(
        &harness,
        &launch,
        "large",
        "Write",
        json!({ "file_path": "big.txt", "content": content }),
    )
    .await;
    let asked = approval(&mut harness).await;
    let ApprovalRequest::FileChanges { changes, .. } = &asked.request else {
        panic!("a write asks with its changes: {:?}", asked.request);
    };
    let [change] = changes.as_slice() else {
        panic!("one write is one change: {changes:?}");
    };
    assert_eq!(change.path, "big.txt", "missing edit target");
    let shown = change.diff.text.len();
    assert!(shown > 0 && shown < 17 * 1024, "{shown} bytes");
    assert_eq!(change.diff.omitted_bytes, (100 * 1024 - shown) as u64);
    harness
        .provider
        .decide(asked.id, ApprovalDecision::Decline)
        .await
        .unwrap();
}

#[tokio::test]
async fn tool_search_and_skill_run_without_asking_even_under_ask_me() {
    let harness = Harness::start(Options {
        settings: ThreadSettings {
            permission: Permission::AskMe,
            plan_mode: true,
            ..ThreadSettings::default()
        },
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;
    for (id, tool, input) in [
        (
            "search",
            "ToolSearch",
            json!({ "query": "select:ExitPlanMode" }),
        ),
        ("skill", "Skill", json!({ "skill": "review" })),
    ] {
        send(&harness, &launch, id, tool, input).await;
        assert_eq!(
            response(&harness, &launch, id).await["behavior"],
            "allow",
            "{id}"
        );
    }
    assert!(harness.details().await.approvals.is_empty());
}

#[tokio::test]
async fn plan_mode_reads_a_file_without_asking_and_a_write_still_does_not_run() {
    for permission in Permission::ALL {
        let mut harness = Harness::start(Options {
            settings: ThreadSettings {
                permission,
                plan_mode: true,
                ..ThreadSettings::default()
            },
            ..Options::default()
        })
        .await;
        let launch = harness.begin(A, 1).await;
        std::fs::write(harness.folder().join("notes.txt"), "notes").unwrap();
        for (id, tool, input) in [
            ("read", "Read", json!({ "file_path": "notes.txt" })),
            ("glob", "Glob", json!({ "pattern": "*.txt" })),
            ("grep", "Grep", json!({ "pattern": "notes" })),
        ] {
            send(&harness, &launch, id, tool, input).await;
            assert_eq!(
                response(&harness, &launch, id).await["behavior"],
                "allow",
                "{permission:?} {id}"
            );
        }
        assert!(
            harness.details().await.approvals.is_empty(),
            "{permission:?}"
        );

        send(
            &harness,
            &launch,
            "write",
            "Write",
            json!({ "file_path": "new.txt" }),
        )
        .await;
        let asked = approval(&mut harness).await;
        assert_eq!(asked.why, AskReason::AskEveryAction, "{permission:?}");
        let frames = harness.received(&launch).await;
        assert!(
            !frames
                .iter()
                .any(|frame| frame["response"]["request_id"] == "write"),
            "{permission:?}: a plan-mode write was answered before the user decided"
        );
    }
}

#[tokio::test]
async fn a_step_the_users_rule_refused_is_recorded_as_refused() {
    let mut harness = Harness::start(Options::default()).await;
    save_rule(&harness, "Edit", ToolRule::Block).await;
    let launch = harness.begin(A, 1).await;
    send(
        &harness,
        &launch,
        "edit-1",
        "Edit",
        json!({ "file_path": "a.rs", "old_string": "a", "new_string": "b" }),
    )
    .await;
    assert_eq!(
        response(&harness, &launch, "edit-1").await["behavior"],
        "deny"
    );
    let event = harness
        .wait_for(|event| matches!(event, ThreadEventBody::ItemCompleted { .. }))
        .await;
    assert!(
        matches!(
            &event,
            ThreadEventBody::ItemCompleted {
                item: AgentItem::FileChanges { id, status: ItemStatus::Declined, .. },
                ..
            } if id == "edit-1"
        ),
        "{event:?}"
    );
}

#[tokio::test]
async fn an_approval_names_the_step_it_is_for() {
    let mut harness = Harness::start(Options {
        settings: ThreadSettings {
            permission: Permission::AskMe,
            ..ThreadSettings::default()
        },
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;
    send(
        &harness,
        &launch,
        "run-1",
        "Bash",
        json!({ "command": "npm test" }),
    )
    .await;
    assert_eq!(
        approval(&mut harness).await.item_id.as_deref(),
        Some("run-1")
    );
}

async fn finished(harness: &Harness, launch: &Launch, id: &str, input: serde_json::Value) {
    let request = json!({
        "subtype": "hook_callback", "callback_id": "kratos-post", "tool_use_id": id, "input": input,
    });
    harness
        .call(
            launch,
            "test/ask",
            json!({ "requestId": id, "request": request }),
        )
        .await;
    response(harness, launch, id).await;
}

#[tokio::test]
async fn a_finished_step_keeps_its_reason_its_output_and_the_lines_it_changed() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    finished(
        &harness,
        &launch,
        "run-1",
        json!({
            "hook_event_name": "PostToolUse", "tool_name": "Bash",
            "tool_input": { "command": "npm test", "description": "Test the change" },
            "tool_response": { "stdout": "2 passed", "stderr": "", "interrupted": false },
        }),
    )
    .await;
    finished(
        &harness,
        &launch,
        "edit-1",
        json!({
            "hook_event_name": "PostToolUse", "tool_name": "Edit",
            "tool_input": { "file_path": "a.rs", "old_string": "a", "new_string": "b" },
            "tool_response": { "structuredPatch": [
                { "oldStart": 3, "oldLines": 1, "newStart": 3, "newLines": 1, "lines": ["-a", "+b"] },
            ] },
        }),
    )
    .await;
    let mut kept = Vec::new();
    while kept.len() < 2 {
        if let ThreadEventBody::ItemCompleted { item, reason, .. } =
            harness.next_event().await.event
        {
            kept.push((item, reason));
        }
    }
    let (AgentItem::Command { output, .. }, reason) = &kept[0] else {
        panic!("{:?}", kept[0]);
    };
    assert_eq!(output.text, "2 passed");
    assert_eq!(reason.as_deref(), Some("Test the change"));
    let (AgentItem::FileChanges { changes, .. }, None) = &kept[1] else {
        panic!("{:?}", kept[1]);
    };
    assert_eq!(changes[0].diff.text, "@@ -3,1 +3,1 @@\n-a\n+b\n");
}

#[tokio::test]
async fn the_to_do_list_follows_the_agent_and_not_its_helpers() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    let (_, mut live) = harness.hub.watch_live(&harness.thread_id);
    let list = |text: &str| {
        json!({
            "hook_event_name": "PostToolUse", "tool_name": "TodoWrite",
            "tool_input": { "todos": [{ "content": text, "status": "in_progress" }] },
            "tool_response": {},
        })
    };
    let mut by_a_helper = list("Helper's own");
    by_a_helper["agent_id"] = json!("agent-1");
    finished(&harness, &launch, "todo-1", by_a_helper).await;
    finished(&harness, &launch, "todo-2", list("Fix it")).await;
    let todos = loop {
        if let kratos_protocol::LiveUpdate::Todos { todos, .. } = live.recv().await.unwrap() {
            break todos;
        }
    };
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].text, "Fix it");
}
