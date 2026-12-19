//! 端到端：agent 提议命令 → 人批准 → 命令注入真实 zsh 并以块回收输出。

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use xihe::agent::Decision;
use xihe_desktop::blocks::{Block, BlockState};
use xihe_desktop::config::ModelConfig;
use xihe_desktop::engine::{self, EngineHandle, TerminalLink, UiCommand, UiEvent};
use xihe_desktop::pty::{PtyMessage, PtySession};
use xihe_desktop::terminal::{TermListener, TerminalState};

const ZSH: &str = "/bin/zsh";

struct Harness {
    session: PtySession,
    state: TerminalState,
    pty_rx: mpsc::Receiver<PtyMessage>,
    block_tx: tokio::sync::watch::Sender<Arc<Vec<Block>>>,
    engine: EngineHandle,
    events: Vec<UiEvent>,
}

fn harness() -> Harness {
    let (tx, rx) = mpsc::channel();
    let session = PtySession::spawn_shell(ZSH, 80, 24, tx).expect("spawn zsh");
    let state = TerminalState::new(80, 24, TermListener::new(session.writer()));
    let (block_tx, block_rx) = tokio::sync::watch::channel(Arc::new(Vec::new()));
    // 强制离线 mock，避免测试环境里的真实密钥。
    let config = ModelConfig {
        api_key: String::new(),
        ..ModelConfig::default()
    };
    let engine = engine::spawn(
        config,
        None,
        TerminalLink {
            writer: session.writer(),
            blocks: block_rx,
        },
    );
    Harness {
        session,
        state,
        pty_rx: rx,
        block_tx,
        engine,
        events: Vec::new(),
    }
}

impl Harness {
    fn pump(&mut self) {
        while let Ok(message) = self.pty_rx.try_recv() {
            if let PtyMessage::Bytes(bytes) = message {
                self.state.advance(&bytes);
            }
        }
        self.block_tx
            .send_replace(Arc::new(self.state.blocks().to_vec()));
        while let Ok(event) = self.engine.events.try_recv() {
            self.events.push(event);
        }
    }

    fn wait_event(&mut self, pred: impl Fn(&UiEvent) -> bool) -> UiEvent {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.pump();
            if let Some(event) = self.events.iter().rev().find(|e| pred(e)) {
                return event.clone();
            }
            assert!(
                Instant::now() < deadline,
                "timed out; events: {:?}; blocks: {:?}",
                self.events,
                self.state
                    .blocks()
                    .iter()
                    .map(|b| (b.id, b.state, b.command.trim().to_string(), b.exit_code))
                    .collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn ask(&mut self, text: &str) {
        self.engine
            .commands
            .send(UiCommand::Ask(text.into()))
            .expect("ask");
    }

    fn decide(&mut self, id: u64, decision: Decision) {
        self.engine
            .commands
            .send(UiCommand::Decide { id, decision })
            .expect("decide");
    }
}

#[test]
fn approved_command_runs_in_the_real_terminal() {
    let mut h = harness();
    h.ask("list the files");
    let approval = h.wait_event(|e| matches!(e, UiEvent::ApprovalNeeded { .. }));
    let UiEvent::ApprovalNeeded { id, call, .. } = approval else {
        unreachable!()
    };
    assert_eq!(call.name, "run_command");
    assert_eq!(call.arguments["command"], "ls");

    h.decide(id, Decision::Approved);
    h.wait_event(|e| matches!(e, UiEvent::EpisodeDone { .. }));

    assert!(
        h.state
            .blocks()
            .iter()
            .any(|b| b.state == BlockState::Done && b.command.trim() == "ls"),
        "the approved command must appear as a terminal block"
    );
    assert!(
        h.events.iter().any(
            |e| matches!(e, UiEvent::ToolFinished { name, ok: true, .. } if name == "run_command")
        ),
        "tool must report success with the block output"
    );
    assert!(h.events.iter().any(|e| matches!(e, UiEvent::Answer { .. })));
    let _ = &h.session;
}

#[test]
fn rejected_command_never_runs() {
    let mut h = harness();
    h.ask("list the files");
    let approval = h.wait_event(|e| matches!(e, UiEvent::ApprovalNeeded { .. }));
    let UiEvent::ApprovalNeeded { id, .. } = approval else {
        unreachable!()
    };

    h.decide(id, Decision::reject("no"));
    let done = h.wait_event(|e| matches!(e, UiEvent::EpisodeDone { .. }));
    let UiEvent::EpisodeDone { snapshot, .. } = done else {
        unreachable!()
    };

    assert!(
        !h.state
            .blocks()
            .iter()
            .any(|b| b.state == BlockState::Done && b.command.trim() == "ls"),
        "a rejected command must never reach the shell"
    );
    assert!(
        snapshot.tool_refusals > 0,
        "rejection must be counted by the observer"
    );
}
#[test]
fn cancelled_approval_is_invalid_and_the_next_turn_can_finish() {
    let mut h = harness();
    h.ask("first");
    let UiEvent::ApprovalNeeded { id, .. } =
        h.wait_event(|e| matches!(e, UiEvent::ApprovalNeeded { .. }))
    else {
        unreachable!()
    };
    h.engine.commands.send(UiCommand::Cancel).unwrap();
    h.wait_event(|e| {
        matches!(
            e,
            UiEvent::EpisodeDone {
                reason: xihe::StopReason::Stopped { .. },
                ..
            }
        )
    });
    assert!(
        !h.events
            .iter()
            .any(|e| matches!(e, UiEvent::ToolStarted { .. } | UiEvent::Answer { .. }))
    );
    h.events.clear();
    h.ask("second");
    let UiEvent::ApprovalNeeded { id: next, .. } =
        h.wait_event(|e| matches!(e, UiEvent::ApprovalNeeded { .. }))
    else {
        unreachable!()
    };
    assert_ne!(next, id);
    h.decide(id, Decision::Approved);
    h.decide(next, Decision::reject("decline second request"));
    h.wait_event(|e| {
        matches!(
            e,
            UiEvent::EpisodeDone {
                reason: xihe::StopReason::Settled,
                ..
            }
        )
    });
    assert!(h.events.iter().any(|e| matches!(e, UiEvent::Answer { .. })));
    assert!(
        !h.events
            .iter()
            .any(|e| matches!(e, UiEvent::ToolStarted { .. }))
    );
}

#[test]
fn shutdown_during_approval_closes_the_engine_without_a_decision() {
    let mut h = harness();
    h.ask("first");
    h.wait_event(|e| matches!(e, UiEvent::ApprovalNeeded { .. }));
    h.engine.commands.send(UiCommand::Shutdown).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !h.engine.events.is_closed() {
        h.pump();
        assert!(
            Instant::now() < deadline,
            "engine remained parked on approval"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    h.pump();
    assert!(
        !h.events
            .iter()
            .any(|e| matches!(e, UiEvent::ToolStarted { .. }))
    );
}

impl Harness {
    fn wait_block(&mut self, command: &str, state: BlockState) -> Block {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.pump();
            if let Some(block) = self
                .state
                .blocks()
                .iter()
                .find(|b| b.state == state && b.command.trim() == command)
            {
                return block.clone();
            }
            assert!(
                Instant::now() < deadline,
                "missing {command} {state:?}: {:?}, {:?}",
                self.state.blocks(),
                self.events
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn cancel_interrupts_the_approved_foreground_job_and_preserves_the_shell() {
    let mut h = harness();
    // 让离线模型固定请求的 ls 在本测试的临时 shell 中保持运行。
    let setup = "function ls { sleep 15; }";
    h.session
        .write_input(format!("{setup}\n").as_bytes())
        .unwrap();
    h.wait_block(setup, BlockState::Done);
    h.ask("list files");
    let UiEvent::ApprovalNeeded { id, .. } =
        h.wait_event(|e| matches!(e, UiEvent::ApprovalNeeded { .. }))
    else {
        unreachable!()
    };
    h.decide(id, Decision::Approved);
    h.wait_block("ls", BlockState::Running);
    h.engine.commands.send(UiCommand::Cancel).unwrap();
    h.wait_event(|e| {
        matches!(
            e,
            UiEvent::EpisodeDone {
                reason: xihe::StopReason::Stopped { .. },
                ..
            }
        )
    });
    assert!(h.events.iter().any(|e| matches!(e, UiEvent::ToolFinished { ok: false, output, .. } if output.contains("Ctrl+C sent"))));
    let block = h.wait_block("ls", BlockState::Done);
    assert_ne!(block.exit_code, Some(0));
    h.session.write_input(b"echo still-alive\n").unwrap();
    assert!(
        h.wait_block("echo still-alive", BlockState::Done)
            .output
            .contains("still-alive")
    );
}

#[test]
fn approval_cannot_overwrite_a_real_shell_line_after_ctrl_a() {
    let mut h = harness();
    let prompt = h.wait_block("", BlockState::Input);
    h.ask("list files");
    let UiEvent::ApprovalNeeded { id, .. } =
        h.wait_event(|e| matches!(e, UiEvent::ApprovalNeeded { .. }))
    else {
        unreachable!()
    };
    h.session.write_input(b";true\x01").unwrap();
    h.decide(id, Decision::Approved);
    let event =
        h.wait_event(|e| matches!(e,UiEvent::ToolFinished { name, .. } if name == "run_command"));
    assert!(
        matches!(event,UiEvent::ToolFinished {ok:false,ref output,..} if output.contains("input changed")),
        "{event:?}"
    );
    assert_eq!(h.state.blocks().last().unwrap().id, prompt.id);
    h.session.write_input(b"\x03").unwrap();
}

#[test]
fn session_learning_needs_explicit_feedback_and_keeps_command_approval() {
    let mut h = harness();
    h.engine.commands.send(UiCommand::Learning(true)).unwrap();
    for n in 1..=4 {
        h.events.clear();
        h.ask("list files");
        let UiEvent::ApprovalNeeded { id, .. } =
            h.wait_event(|e| matches!(e, UiEvent::ApprovalNeeded { .. }))
        else {
            unreachable!()
        };
        h.decide(id, Decision::Approved);
        h.wait_event(|e| matches!(e, UiEvent::EpisodeDone { .. }));
        let UiEvent::Learning {
            key: Some(key),
            stats,
            ..
        } = h.wait_event(|e| matches!(e, UiEvent::Learning { key: Some(_), .. }))
        else {
            unreachable!()
        };
        assert_eq!(stats.accepted, n - 1);
        if n == 4 {
            assert_eq!(stats.reused, 1);
        }
        h.engine
            .commands
            .send(UiCommand::Review(key, xihe::Feedback::Accepted))
            .unwrap();
        let UiEvent::Learning { skill, .. } =
            h.wait_event(|e| matches!(e,UiEvent::Learning{stats,..} if stats.accepted==n))
        else {
            unreachable!()
        };
        assert_eq!(!skill.is_empty(), n >= 3);
    }
    h.engine.commands.send(UiCommand::Rollback).unwrap();
    h.wait_event(
        |e| matches!(e,UiEvent::Learning{stats,skill,..} if stats.rollbacks==1 && skill.is_empty()),
    );
}
