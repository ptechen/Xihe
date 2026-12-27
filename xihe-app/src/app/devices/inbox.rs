use super::*;
trait PhaseLabel {
    fn label(self) -> &'static str;
}
impl PhaseLabel for Phase {
    fn label(self) -> &'static str {
        tr(match self {
            Self::Waiting => MeshWaiting,
            Self::Shared => MeshSaved,
            Self::Rejected => MeshDenied,
            Self::Approved => MeshApproved,
            Self::Running => Running,
            Self::Failed => RunFailed,
            Self::Interrupted => Interrupted,
            Self::Completed => Completed,
        })
    }
}
trait NeedsApproval {
    fn needs_approval(&self) -> bool;
}

impl NeedsApproval for Item {
    fn needs_approval(&self) -> bool {
        self.incoming
            && self.content.kind != Kind::Board
            && self.content.kind.task()
            && self.phase == Phase::Waiting
    }
}

// Compare host revisions, not arrival time. A delayed packet must not revive an old decision.
fn notice(item: &Item) -> Option<(&str, &str, u64)> {
    if !item.incoming || item.content.kind != Kind::Notice {
        return Option::None;
    }
    let mut parts = item.content.title.split_whitespace();
    let (state, id, revision) = (parts.next()?, parts.next()?, parts.next()?.parse().ok()?);
    if parts.next().is_some() || id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Option::None;
    }
    Some((state, id, revision))
}
fn actionable(item: &Item, items: &[Item]) -> bool {
    let Some(("approval" | "review" | "suspended", id, current)) = notice(item) else {
        return item.needs_approval();
    };
    !items.iter().any(|v| {
        v.peer == item.peer && notice(v).is_some_and(|(_, key, rev)| key == id && rev > current)
    })
}

fn compose_reply(ui: Ui, text: &str) {
    if ui.composer.text.with_untracked(String::is_empty)
        && ui.composer.image.with_untracked(String::is_empty)
    {
        ui.open(String::new(), ui.session.agent.get_untracked());
    } else {
        ui.goto(Route::Chat);
    }
    // Opening a new conversation can restore an earlier unsent draft.
    ui.edited();
    ui.composer.text.update(|draft| {
        if !draft.is_empty() {
            draft.push_str("\n\n");
        }
        draft.push_str(text);
    });
}

#[test]
fn device_reply_keeps_the_restored_new_chat_draft() {
    Owner::new().with(|| {
        untrack(|| {
            let ui = Ui::new();
            ui.composer.text.set("草稿".into());
            ui.select("main".into(), "other".into());
            compose_reply(ui, "设备回复");
            assert_eq!(ui.composer.text.get(), "草稿\n\n设备回复");
            assert!(ui.session.room.get().is_empty());
        })
    });
}

impl Link {
    fn controls(self, item: &Item) -> AnyView {
        let Some((state, id, rev)) = notice(item) else {
            return ().into_any();
        };
        if !self.state.with_untracked(|s| actionable(item, &s.items)) {
            return ().into_any();
        }
        let opts = match state {
            "approval" => vec![("deny", Deny), ("approve", AllowOnce)],
            "review" if item.content.text.contains(&format!("/accept {id} {rev}")) => {
                vec![("reject", RemoteReject), ("accept", RemoteAccept)]
            }
            "review" => vec![("reject", RemoteReject)],
            "suspended" => vec![("cancel", RemoteCancel), ("resume", RemoteResume)],
            _ => return ().into_any(),
        };
        let peer = item.peer.clone();
        view!{<div class="mesh-choices">{opts.into_iter().map(|(action,label)|{
            let command=format!("/{action} {id} {rev}");
            let peer=peer.clone();
            view!{<button disabled=move||self.pending.get() on:click=move|_|{
                if window().confirm_with_message(&format!("{}\n{}",tr(label),command)).unwrap_or(false){
                    self.request(Action::Send{peers:vec![peer.clone()],content:Content{kind:Kind::Board,text:command.clone(),..Default::default()},agent:String::new(),model:String::new(),delay:0})
                }
            }>{tr(label)}</button>}
        }).collect_view()}</div>}.into_any()
    }
    fn row(self, item: Item, name: String, summary: Option<String>) -> impl IntoView {
        let controls = self.controls(&item);
        let id = item.id.clone();
        let decide = move |allow| {
            let a = self.ui.current();
            self.request(Action::Decide {
                id: id.clone(),
                allow,
                agent: a.id,
                model: a.model,
            })
        };
        let one = decide.clone();
        let approval = item.needs_approval();
        let review = item.content.kind == Kind::Review;
        let shared = matches!(
            item.content.kind,
            Kind::Skill | Kind::Memory | Kind::Experience
        );
        let title = item.content.title.clone();
        let body = item.content.text.clone();
        let draft = if item.answer.is_empty() {
            body.clone()
        } else {
            item.answer.clone()
        };
        let scheduled =
            !item.incoming && item.pending && item.due > js_sys::Date::now() as u64 / 1000;
        let clear = scheduled
            || (!item.pending
                && !matches!(
                    item.phase,
                    Phase::Waiting | Phase::Approved | Phase::Running
                ));
        view! {
            <article class="mesh-item">
              <div class="mesh-meta">
                <strong>{tr(if item.incoming{MeshFrom}else{MeshSent})}" "{name}" · "{item.content.kind.label()}</strong>
                <span class:connected=item.phase==Phase::Completed>{if item.pending&&item.phase==Phase::Shared{""}else{item.phase.label()}}
                {item.pending.then(||tr(MeshPending))}</span>
              </div>
              <small>{i18n::local_time(if scheduled{item.due}else{item.created})}" · "{item.content.title}</small>
              <pre>{item.content.text}</pre>
              {(!item.content.image.is_empty()).then(||view!{<img src=item.content.image alt=tr(MeshPhoto)/>})}
              {(!item.answer.is_empty()).then(||view!{<pre class="mesh-result">{item.answer}</pre>})}
              {controls}
              {approval.then(||view!{
                  <small>{tr(if review{MeshOwner}else{MeshApproveHint})}</small>
                  {(item.content.kind==Kind::Web).then(||view!{<code>{move||{let c=self.ui.board().connections;format!("{} {}",c.page,c.steps)}}</code>})}
                  <div class="mesh-choices">
                    <button disabled=move||self.pending.get() on:click=move|_|one(false)>{tr(Deny)}</button>
                    <button class="on" disabled=move||self.pending.get() on:click=move|_|decide(true)>{tr(if review{AllowOnce}else{MeshAccept})}</button>
                  </div>
              })}
              <div class="mesh-choices">
              {(shared&&item.incoming).then(||view!{
                 <button on:click=move|_|self.ui.panel(center::Panel::Write(Knowledge{title:title.clone(),body:body.clone(),skill:item.content.kind==Kind::Skill,..Default::default()}))>{tr(MeshReviewImport)}</button>
              })}
              {summary.map(|body|view!{<button on:click=move|_|compose_reply(self.ui,&body)>{tr(MeshMerge)}</button>})}
              {(!approval).then(||view!{<button on:click=move|_|compose_reply(self.ui,&draft)>{tr(MeshContinue)}</button>})}
              {clear.then(||view!{<button disabled=move||self.pending.get() on:click=move|_|self.request(Action::Dismiss{id:item.id.clone()})>{tr(if scheduled{MeshReset}else{MeshDelete})}</button>})}
              </div>
            </article>
        }
    }
    pub(super) fn approvals(self) -> impl IntoView {
        view! {
            <Show when=move||self.state.with(|s|s.items.iter().any(|v|actionable(v,&s.items)))>
                <section class="mesh-approvals">
                    <h3>{tr(MeshApprovals)}</h3>
                    <small>{move||self.agent_label()}</small>
                    {self.records(true)}
                </section>
            </Show>
        }
    }

    pub(super) fn inbox(self) -> impl IntoView {
        let count = move || {
            self.state.with(|s| {
                s.items
                    .iter()
                    .filter(|item| !actionable(item, &s.items))
                    .count()
            })
        };
        view! {
            <Show when=move||count()!=0>
                <details class="mesh-panel mesh-history">
                    <summary title=tr(MeshEmpty)>
                        {icon("history")}{tr(MeshInbox)}<span>{count}</span>{icon("down")}
                    </summary>
                    {self.records(false)}
                </details>
            </Show>
        }
    }

    fn records(self, approval: bool) -> impl IntoView {
        let items = Memo::new(move |_| {
            self.state.with(|s| {
                s.items
                    .iter()
                    .filter(|item| actionable(item, &s.items) == approval)
                    .cloned()
                    .collect::<Vec<_>>()
            })
        });
        view! {
            {move||items.get().into_iter().map(|item|{
                let name=self.state.with(|s|s.peers.iter().find(|p|p.id==item.peer).map(|p|p.name.clone()).unwrap_or_default());
                let summary=items.with(|rows|{
                    if item.batch.is_empty() || !rows.iter().find(|i|i.batch==item.batch).is_some_and(|i|i.id==item.id) {
                        return Option::None;
                    }
                    let replies=rows.iter().filter(|i|i.batch==item.batch&&i.phase==Phase::Completed)
                        .map(|i|{
                            let source=self.state.with(|s|s.peers.iter().find(|p|p.id==i.peer).map(|p|p.name.clone()).unwrap_or_default());
                            format!("【{source}】\n{}",i.answer)
                        }).collect::<Vec<_>>();
                    (replies.len()>1).then(||format!("{}\n{}\n\n{}",tr(MeshCombine),item.content.text,replies.join("\n\n")))
                });
                self.row(item,name,summary)
            }).collect_view()}
        }
    }
}
