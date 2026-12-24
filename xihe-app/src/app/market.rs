use super::*;
use heck::ToKebabCase;
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    All,
    Skills,
    Plugins,
    Installed,
}

trait CatalogItem {
    fn matches(&self, query: &str) -> bool;
    fn badge(&self) -> (&'static str, usize);
}

impl CatalogItem for Listing {
    fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || [&self.name, &self.summary, &self.source, &self.publisher]
                .iter()
                .any(|s| s.to_lowercase().contains(query))
    }
    fn badge(&self) -> (&'static str, usize) {
        match self.source.as_str() {
            "xihe:clock" => ("clock", 4),
            "xihe:review" => ("brain", 0),
            "xihe:minutes" => ("doc", 3),
            _ => {
                let name = self.name.to_lowercase();
                for (term, glyph, tone) in [
                    ("weather", "cloud", 2),
                    ("lobster", "bolt", 1),
                    ("search", "search", 5),
                    ("code", "code", 0),
                    ("voice", "audio", 7),
                    ("audio", "audio", 7),
                    ("git", "code", 3),
                    ("note", "pen", 2),
                    ("pdf", "doc", 1),
                    ("music", "audio", 5),
                    ("model", "layers", 6),
                ] {
                    if name.contains(term) {
                        return (glyph, tone);
                    }
                }
                let tone = self.name.bytes().map(usize::from).sum::<usize>() % 8;
                (if self.plugin { "plug" } else { "skill" }, tone)
            }
        }
    }
}

fn tile(item: &Listing, installed: bool) -> AnyView {
    let (glyph, tone) = item.badge();
    let class = format!("tile tone{tone}");
    let local = !item.source.starts_with("xihe:") && (installed || item.source.starts_with('/'));
    if !local && item.icon.is_none() {
        return view! {<div class=class>{icon(glyph)}</div>}.into_any();
    }
    let artwork = RwSignal::new(None::<String>);
    let loaded = RwSignal::new(false);
    let remote = item.icon.clone();
    if local {
        let source = item.source.clone();
        let plugin = item.plugin;
        spawn_local(async move {
            let result = call::<Option<String>>(Request::ExtensionIcon { source, plugin }).await;
            artwork.try_set(result.ok().flatten().or(remote));
        });
    } else {
        artwork.set(remote);
    }
    view! {
        <div class=class class:original=move||loaded.get()>
            {move||{
                let Some(value) = artwork.get() else {return icon(glyph).into_any()};
                if let Some(emoji) = value.strip_prefix("emoji:") {
                    return view!{<span aria-hidden="true" class="extension-emoji">{emoji.to_owned()}</span>}.into_any();
                }
                if let Some(name) = value.strip_prefix("lucide:")
                    && let Some(symbol) = typed_lucide::Icon::from_name(&name.to_kebab_case()) {
                    // Only the static, compiled Lucide catalog supplies SVG markup.
                    return view!{<i aria-hidden="true" data-i="lucide" inner_html=symbol.svg()></i>}.into_any();
                }
                let src = if let Some(hash) = value.strip_prefix("/api/v1/skill-icons/")
                    && Listing::valid_icon_hash(hash) {
                    format!("https://clawhub.ai{value}")
                } else if value.starts_with("data:image/") {
                    value
                } else {
                    return icon(glyph).into_any()
                };
                view!{
                    {icon(glyph)}
                    <img alt="" loading="lazy" decoding="async" crossorigin="anonymous"
                         referrerpolicy="no-referrer" on:load=move|_|{loaded.try_set(true);}
                         on:error=move|_|{artwork.try_set(None);} src=src/>
                }.into_any()
            }}
        </div>
    }.into_any()
}

fn heading(item: &Listing, installed: bool) -> impl IntoView + use<> {
    let kind = if item.plugin { "插件" } else { "技能" };
    let publisher = if item.publisher.is_empty() {
        "ClawHub"
    } else {
        item.publisher.as_str()
    };
    let detail = format!("{} {}", publisher, item.version);
    view! {
        {tile(item, installed)}
        <div class="identity"><h3 class="cut" title=item.name.clone()>{item.name.clone()}</h3>
          <div class="meta">{kind}<em></em><span class="cut">{detail}</span></div>
        </div>
    }
}

fn installed(ui: Ui, addon: Addon) -> impl IntoView {
    let enable = !ui.current().addons.contains(&addon.id);
    let entry = addon.clone();
    let id = addon.id.clone();
    let label = addon.info.name.clone();
    let missing = !addon.missing.is_empty();
    let title = heading(&addon.info, true);
    view! {
      <div class="item card installed">
        <div class="cardhead">{title}
          <button class="get" class:enabled=!enable disabled=missing&&enable on:click=move|_|{
            if enable&&entry.info.plugin{ui.edit(Edit::Enable(entry.clone()))}
            else{ui.apply(Request::Toggle{agent:ui.agent.get_untracked(),id:entry.id.clone(),enable})}
          }>{if enable{"启用"}else{"停用"}}</button>
        </div>
        <p class="clamp">{addon.info.summary}</p>
        {missing.then(||view!{<div class="issue">{format!("暂不可用  {}",addon.missing.join("、"))}</div>})}
        <div class="actions">
          <div class="grow">
            {(!addon.skills.is_empty()).then(||view!{<small>{format!("技能  /{}",addon.skills.join("  /"))}</small>})}
            {(!addon.tools.is_empty()).then(||view!{<small>{format!("工具  {}",addon.tools.join("、"))}</small>})}
          </div>
          {addon.info.plugin.then(||view!{<button class="icon" title="插件配置" aria-label="插件配置" on:click=move|_|ui.edit(Edit::Config(id.clone()))>{icon("code")}</button>})}
          <button class="icon" aria-label="卸载" title="卸载" on:click=move|_|ui.edit(Edit::Delete("addon".into(),addon.id.clone(),label.clone()))>{icon("delete")}</button>
        </div>
      </div>
    }
}

fn listing(ui: Ui, item: Listing, exists: bool, catalog: Catalog) -> impl IntoView {
    let title = heading(&item, exists);
    let summary = item.summary.clone();
    let action = if item.gateway_only && !exists {
        view! {<span class="gateway-label" title="此内置插件依赖 OpenClaw 运行时，请通过网关使用">"网关内置"</span>}.into_any()
    } else {
        view! {
            <button class="get" class:done=exists on:click=move|_|{
                if exists { catalog.select(Tab::Installed) }
                else { ui.edit(Edit::Install(item.clone())) }
            }>{icon(if exists{"check"}else{"plus"})}{if exists{"已安装"}else{"安装"}}</button>
        }
        .into_any()
    };
    view! {<div class="item card">
        <div class="cardhead">{title}{action}</div>
        <p class="clamp" title=summary.clone()>{summary.clone()}</p>
    </div>}
}

impl Tab {
    fn includes(self, plugin: bool) -> bool {
        match self {
            Self::All => true,
            Self::Skills => !plugin,
            Self::Plugins => plugin,
            Self::Installed => false,
        }
    }
}

const BATCH: usize = 24;

#[derive(Clone, Copy)]
enum Fetch {
    First,
    Next,
    Retry,
}

#[derive(Clone, Default)]
struct Feed {
    started: bool,
    pending: bool,
    cursor: Option<String>,
    warning: String,
    limited: bool,
}

impl Feed {
    fn accepts(&self, fetch: Fetch) -> bool {
        !self.pending
            && match fetch {
                Fetch::First => !self.started,
                Fetch::Next => self.warning.is_empty() && (!self.started || self.cursor.is_some()),
                Fetch::Retry => !self.warning.is_empty(),
            }
    }
}

#[derive(Clone, Copy)]
struct Catalog {
    tab: RwSignal<Tab>,
    query: RwSignal<String>,
    by_name: RwSignal<bool>,
    local: RwSignal<Option<Vec<Listing>>>,
    remote: RwSignal<Vec<Listing>>,
    feeds: RwSignal<[Feed; 2]>,
    online_only: RwSignal<bool>,
    visible: RwSignal<usize>,
    epoch: RwSignal<usize>,
}

impl Catalog {
    fn new(ui: Ui) -> Self {
        let catalog = Self {
            tab: RwSignal::new(Tab::All),
            query: RwSignal::new(String::new()),
            by_name: RwSignal::new(false),
            local: RwSignal::new(None),
            remote: RwSignal::new(vec![]),
            feeds: RwSignal::new(Default::default()),
            online_only: RwSignal::new(false),
            visible: RwSignal::new(BATCH),
            epoch: RwSignal::new(0),
        };
        spawn_local(async move {
            let result = call::<Vec<Listing>>(Request::Local).await;
            if catalog.local.try_get_untracked().is_none() {
                return;
            }
            catalog.local.set(Some(result.unwrap_or_else(|e| {
                ui.error.set(e);
                vec![]
            })));
        });
        catalog
    }

    fn reset(self, query: String) {
        self.epoch.update(|v| *v += 1);
        self.query.set(query);
        self.remote.set(vec![]);
        self.feeds.set(Default::default());
        self.online_only.set(false);
        self.visible.set(BATCH);
    }

    fn select(self, tab: Tab) {
        if let Some(section) = document().get_element_by_id("market") {
            section.set_scroll_top(0);
        }
        self.tab.set(tab);
        self.visible.set(BATCH);
        let submitted = self.feeds.with_untracked(|f| f.iter().any(|s| s.started));
        let typed = self.query.with_untracked(|q| !q.trim().is_empty());
        if typed && (!submitted || tab == Tab::Installed) {
            self.reset(String::new());
        } else if self.online_only.get_untracked() || typed {
            self.fetch(Fetch::First);
        }
    }

    fn search(self) {
        if self.tab.get_untracked() == Tab::Installed
            || untrack(|| self.active().any(|f| f.pending))
        {
            return;
        }
        let query = self.query.get_untracked();
        if query.trim().is_empty() {
            self.online_only.set(true);
            self.visible.set(BATCH);
        } else {
            self.reset(query);
        }
        self.fetch(Fetch::First);
    }

    // Each category owns its cursor, including when both are shown in "全部".
    fn fetch(self, fetch: Fetch) {
        let tab = self.tab.get_untracked();
        let epoch = self.epoch.get_untracked();
        for plugin in [false, true] {
            let index = usize::from(plugin);
            let feed = self.feeds.with_untracked(|f| f[index].clone());
            if !tab.includes(plugin) || !feed.accepts(fetch) {
                continue;
            }
            self.feeds.update(|f| {
                f[index].started = true;
                f[index].pending = true;
                f[index].warning.clear();
            });
            let query = self.query.get_untracked();
            let cursor = feed.cursor;
            spawn_local(async move {
                let result = call::<CatalogPage>(Request::Search {
                    plugin,
                    query,
                    cursor: cursor.clone(),
                })
                .await;
                if self.epoch.try_get_untracked() != Some(epoch) {
                    return;
                }
                self.feeds.update(|f| {
                    let state = &mut f[index];
                    state.pending = false;
                    match result {
                        Ok(page) => {
                            state.limited = page.limited;
                            state.cursor = page
                                .next_cursor
                                .filter(|next| Some(next) != cursor.as_ref());
                            self.remote.update(|rows| rows.extend(page.items));
                        }
                        Err(error) => {
                            let kind = if plugin { "插件" } else { "技能" };
                            state.warning = format!("{kind}加载失败 · {error}");
                        }
                    }
                });
            });
        }
    }

    fn active(self) -> impl Iterator<Item = Feed> {
        let tab = self.tab.get();
        self.feeds
            .get()
            .into_iter()
            .enumerate()
            .filter_map(move |(i, f)| tab.includes(i == 1).then_some(f))
    }

    fn next(self, total: usize) {
        if self.tab.get_untracked() == Tab::Installed || self.local.with_untracked(Option::is_none)
        {
            return;
        }
        if self.visible.get_untracked() < total {
            self.visible.update(|v| *v = (*v + BATCH).min(total));
            return;
        }
        // A keyword search returns a single ranked set. Only browse requests use cursors.
        if self.query.with_untracked(|q| !q.trim().is_empty()) {
            return;
        }
        if untrack(|| {
            self.active().any(|f| f.pending || !f.warning.is_empty())
                || !self.active().any(|f| f.accepts(Fetch::Next))
        }) {
            return;
        }
        self.visible.set(total + BATCH);
        self.fetch(Fetch::Next);
    }

    fn rows(self, ui: Ui) -> Vec<(Listing, bool)> {
        let tab = self.tab.get();
        let q = self.query.get().trim().to_lowercase();
        let addons = ui.state.with(|s| s.data.addons.clone());
        let existing = addons
            .iter()
            .map(|a| (a.info.plugin, a.info.source.as_str()))
            .collect::<HashSet<_>>();
        let mut seen = HashSet::new();
        let online = self.online_only.get();
        if self.local.with(Option::is_none) && !online {
            return vec![];
        }
        let mut rows = self
            .local
            .get()
            .unwrap_or_default()
            .into_iter()
            .chain(addons.iter().map(|a| a.info.clone()))
            .filter(|l| !online && l.matches(&q))
            .chain(self.remote.get())
            .filter(|l| tab.includes(l.plugin) && seen.insert((l.plugin, l.source.clone())))
            .map(|item| {
                let found = existing.contains(&(item.plugin, item.source.as_str()));
                (item, found)
            })
            .collect::<Vec<_>>();
        if self.by_name.get() {
            rows.sort_by_cached_key(|(l, _)| l.name.to_lowercase());
        }
        rows
    }

    fn installed_cards(self, ui: Ui) -> AnyView {
        let q = self.query.get().trim().to_lowercase();
        let mut addons = ui.state.with(|s| s.data.addons.clone());
        addons.retain(|a| a.info.matches(&q));
        if self.by_name.get() {
            addons.sort_by_cached_key(|a| a.info.name.to_lowercase());
        }
        if addons.is_empty() {
            return view! {<div class="blank">"没有匹配的已安装扩展"</div>}.into_any();
        }
        addons
            .into_iter()
            .map(|a| installed(ui, a))
            .collect_view()
            .into_any()
    }
}

#[component]
pub(super) fn Market(ui: Ui) -> impl IntoView {
    let c = Catalog::new(ui);
    let rows = Memo::new(move |_| c.rows(ui));
    let total = move || rows.with(Vec::len);
    let more = move || c.next(rows.with_untracked(Vec::len));
    let pending = move || c.active().any(|f| f.pending);
    let error = move || {
        c.active()
            .map(|f| f.warning)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let typed = move || c.query.with(|q| !q.trim().is_empty());
    let local_filter = move || typed() && !c.active().any(|f| f.started);
    let scroll = NodeRef::<leptos::html::Section>::new();
    view! {
      <section class="scroll" id="market" node_ref=scroll on:scroll=move|_|{
          if let Some(el) = scroll.get_untracked()
              && el.scroll_top()>0 && el.scroll_height()-el.scroll_top()-el.client_height()<440 {
              more();
          }
      }><div class="content">
        <div class="hero">
          <div><h2>"扩展市场"</h2><p class="cut">{move||format!("为{}添加技能与插件",ui.current().name)}</p></div>
          <div class="stack" aria-hidden="true" inner_html=include_str!("stack.svg")></div>
        </div>
        <div class="fields">
          <form class="find" on:submit=move|e|{e.prevent_default();c.search()}>
            <button type="submit" title="搜索" aria-label="搜索">{icon("search")}</button>
            <input id="market-search" type="search" aria-label="搜索扩展"
              placeholder=move||if c.tab.get()==Tab::Installed{"搜索已安装扩展"}else{"搜索 ClawHub 和本机扩展"}
              prop:value=move||c.query.get() on:input=move|e|c.reset(event_target_value(&e))/>
            <kbd>"⌘ K"</kbd>
          </form>
          <button class="import" on:click=move|_|ui.edit(Edit::Local)>{icon("plus")}"本地导入"</button>
        </div>
        <div class="tabs">
          {[(Tab::All,"全部"),(Tab::Skills,"技能"),(Tab::Plugins,"插件"),(Tab::Installed,"已安装")].into_iter().map(|(tab,title)|view!{
            <button class:current=move||c.tab.get()==tab on:click=move|_|c.select(tab)>{title}
              {(tab==Tab::Installed).then(||view!{<small>{move||ui.state.with(|s|s.data.addons.len())}</small>})}
            </button>
          }).collect_view()}
          <span></span><button class="sort" on:click=move|_|c.by_name.update(|v|*v = !*v)>{move||if c.by_name.get(){"按名称"}else{"推荐排序"}}{icon("down")}</button>
        </div>
        <Show when=move||c.tab.get()!=Tab::Installed fallback=move||view!{<div class="cards">{move||c.installed_cards(ui)}</div>}>
          <div class="catalog-status">
            <span>{move||if c.local.with(Option::is_none) {"正在读取扩展…".to_string()}
                else if c.online_only.get(){format!("ClawHub · 已加载 {} 项",total())}
                else if typed(){format!("匹配 {} 项",total())}
                else if !c.remote.with(Vec::is_empty){format!("本机和 ClawHub · 已加载 {} 项",total())}
                else{format!("本机 {} 项",total())}}</span>
            <button on:click=move|_|{
                if c.online_only.get(){c.online_only.set(false);c.visible.set(BATCH)}
                else{c.search()}
            }>{move||if c.online_only.get(){"返回本机"}else if typed(){"搜索 ClawHub"}else{"浏览 ClawHub"}}</button>
          </div>
          <Show when=move||!ui.state.with(|s|s.cli)&&c.active().any(|f|f.started)>
            <p class="search-status">"安装 ClawHub 扩展需要 OpenClaw CLI。"</p>
          </Show>
          <div class="cards">
            <For each=move||rows.with(|list| list.iter().take(c.visible.get()).cloned().collect::<Vec<_>>())
                 key=|(item,exists)| (item.plugin,item.source.clone(),item.icon.clone(),*exists)
                 children=move|(item,exists)| listing(ui,item,exists,c)/>
          </div>
          <div class="catalog-footer" role="status">
            {move||{
                if c.local.with(Option::is_none){return ().into_any()}
                if pending(){return view!{<span>"正在加载 ClawHub…"</span>}.into_any()}
                let message = error();
                if !message.is_empty(){return view!{<span>{message}</span><button on:click=move|_|c.fetch(Fetch::Retry)>"重试"</button>}.into_any()}
                if total()>c.visible.get() || (!typed() && c.active().any(|f|f.accepts(Fetch::Next))){
                    return view!{<button on:click=move|_|more()>{if total()>c.visible.get(){"加载更多"}else{"加载更多 ClawHub 扩展"}}</button>}.into_any()
                }
                let text=if c.active().any(|f|f.limited){"已达到搜索上限，试试更具体的关键词。"}
                    else if total()==0 && local_filter(){"本机暂无匹配结果，按回车搜索 ClawHub。"}
                    else if total()==0{"暂无匹配结果"}
                    else{"已显示全部结果"};
                view!{<span>{text}</span>}.into_any()
            }}
          </div>
        </Show>
      </div></section>
    }
}
