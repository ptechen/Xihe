use super::*;
impl Phase {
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
impl Link {
    fn compose_reply(self, text: String) {
        if !self.ui.draft.get_untracked().is_empty() {
            self.ui.draft.update(|d| {
                d.push_str("\n\n");
                d.push_str(&text);
            });
            self.ui.goto(Route::Chat);
        } else {
            self.ui.open(String::new(), self.ui.agent.get_untracked());
            self.ui.draft.set(text);
        }
    }
    fn row(self, item: Item, name: String, summary: Option<String>) -> impl IntoView {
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
        let approval = item.incoming && item.content.kind.task() && item.phase == Phase::Waiting;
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
              {summary.map(|body|view!{<button on:click=move|_|self.compose_reply(body.clone())>{tr(MeshMerge)}</button>})}
              {(!approval).then(||view!{<button on:click=move|_|self.compose_reply(draft.clone())>{tr(MeshContinue)}</button>})}
              {clear.then(||view!{<button disabled=move||self.pending.get() on:click=move|_|self.request(Action::Dismiss{id:item.id.clone()})>{tr(if scheduled{MeshReset}else{MeshDelete})}</button>})}
              </div>
            </article>
        }
    }
    pub(super) fn inbox(self) -> impl IntoView {
        view! {
            <section>
            <h3>{tr(MeshInbox)}</h3>
            {move||self.state.with(|s|{
                if s.items.is_empty(){return view!{<small>{tr(MeshEmpty)}</small>}.into_any()}
                let mut items=s.items.clone();
                items.sort_by_key(|i|!(i.incoming && i.phase==Phase::Waiting));
                items.into_iter().map(|item|{
                    let name=s.peers.iter().find(|p|p.id==item.peer).map(|p|p.name.clone()).unwrap_or_default();
                    let summary=if !item.batch.is_empty() && s.items.iter().find(|i|i.batch==item.batch).is_some_and(|i|i.id==item.id){
                        let replies=s.items.iter().filter(|i|i.batch==item.batch&&i.phase==Phase::Completed)
                            .map(|i|{
                                let source=s.peers.iter().find(|p|p.id==i.peer).map(|p|p.name.as_str()).unwrap_or_default();
                                format!("【{source}】\n{}",i.answer)
                            }).collect::<Vec<_>>();
                        (replies.len()>1).then(||format!("{}\n{}\n\n{}",tr(MeshCombine),item.content.text,replies.join("\n\n")))
                    }else{Option::None};
                    self.row(item,name,summary)
                }).collect_view().into_any()
            })}
            </section>
        }
    }
}
