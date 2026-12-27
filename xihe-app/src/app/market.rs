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
            || self.matches_builtin(query)
            || [
                self.name.as_str(),
                &self.summary,
                &self.source,
                &self.publisher,
                self.display_publisher(),
            ]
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
    let kind = if item.plugin {
        tr(TextKey::Plugin)
    } else {
        tr(TextKey::Skills)
    };
    let publisher = item.display_publisher();
    let detail = format!("{} {}", publisher, item.version);
    let name = item.display_name();
    view! {
        {tile(item, installed)}
        <div class="identity"><h3 class="cut" title=name.clone()>{name.clone()}</h3>
          <div class="meta">{kind}<em></em><span class="cut">{detail}</span></div>
        </div>
    }
}

enum ExtensionSource {
    Workspace { can_toggle: bool },
    Market { bound: bool, missing: bool },
}

struct ExtensionCard {
    source: ExtensionSource,
    info: Listing,
    enabled: bool,
    detail: String,
    issues: Vec<String>,
    names: Vec<String>,
    tools: Vec<String>,
}

impl ExtensionCard {
    fn render(
        self,
        ui: Ui,
        toggle: impl Fn() + Send + Sync + 'static,
        footer: impl IntoView + 'static,
    ) -> AnyView {
        let workspace = matches!(self.source, ExtensionSource::Workspace { .. });
        // Only installed packages can request artwork from the package store.
        let title = heading(&self.info, !workspace);
        let description = self.info.display_description();
        let enabled = self.enabled;
        let unavailable = matches!(
            self.source,
            ExtensionSource::Workspace { can_toggle: false }
        );
        let blocked =
            !enabled && matches!(self.source, ExtensionSource::Market { missing: true, .. });
        let status = match self.source {
            ExtensionSource::Workspace { can_toggle: false } => TextKey::Unavailable,
            ExtensionSource::Market { bound: false, .. } => TextKey::Unbound,
            _ if enabled => TextKey::Enabled,
            _ => TextKey::Disabled,
        };
        let button = (!unavailable).then(||view!{
            <button class="get" class:enabled=enabled disabled=move||blocked||ui.pending.get()
                on:click=move|_|toggle()>{tr(if enabled {TextKey::Disable} else {TextKey::Enable})}</button>
        });
        view! {
            <div class="item card installed" class:workspace-skill=workspace>
                <div class="cardhead">{title}{button}</div>
                {(!description.is_empty()).then(||view!{<p class="clamp" title=description>{description.clone()}</p>})}
                <div class="pin"><b class:active=enabled>{tr(status)}</b>{self.detail}</div>
                {self.issues.into_iter().map(|msg|view!{<div class="issue">{msg}</div>}).collect_view()}
                {(!self.names.is_empty() || !self.tools.is_empty()).then(||view!{
                    <div class="actions">
                        <div class="grow">
                            {(!self.names.is_empty()).then(||view!{<small>{tr(FormatKey::ListedSkills(&self.names.join("  ")))}</small>})}
                            {(!self.tools.is_empty()).then(||view!{<small>{tr(FormatKey::ListedTools(&self.tools.join(tr(TextKey::ListSeparator))))}</small>})}
                        </div>
                    </div>
                })}
                {footer}
            </div>
        }.into_any()
    }
}

pub(super) fn workspace_skill(ui: Ui, agent: &str, entry: SkillFolder) -> AnyView {
    let owner = agent.to_owned();
    let folder = entry.folder;
    let enabled = entry.enabled;
    let mut issues = Vec::new();
    let mut names = Vec::new();
    if !entry.issue.is_empty() {
        issues.push(i18n::message(&entry.issue));
    }
    if entry.can_toggle && enabled {
        ui.state.with(|s| {
            if let Some(command) = s
                .skill_menu
                .get(agent)
                .and_then(|menu| menu.iter().find(|c| c.name == entry.name))
            {
                if !command.issue.is_empty() {
                    issues = vec![command.help()];
                } else if command.source == folder {
                    names.push(format!("/{}", command.name));
                }
            }
        });
    }
    let card = ExtensionCard {
        source: ExtensionSource::Workspace {
            can_toggle: entry.can_toggle,
        },
        info: Listing {
            name: entry.name,
            summary: entry.description,
            plugin: folder.starts_with("plugins/"),
            publisher: tr(TextKey::Workspace).into(),
            ..Default::default()
        },
        enabled,
        detail: if entry.can_toggle {
            format!("{folder}/SKILL.md")
        } else {
            folder.clone()
        },
        issues,
        names,
        tools: vec![],
    };
    card.render(
        ui,
        move || {
            ui.apply(Request::ToggleWorkspaceSkill {
                agent: owner.clone(),
                folder: folder.clone(),
                enable: !enabled,
            })
        },
        (),
    )
}

pub(super) fn installed(ui: Ui, global: Addon, agent: &Agent) -> AnyView {
    let id = global.id.clone();
    let binding = agent.bindings.get(&id);
    let bound = binding.is_some();
    let enable = !agent.addons.contains(&id);
    let pinned = binding.map(|b| b.version.as_str()).unwrap_or("");
    let Some(addon) = ui.state.with(|s| s.data.version(&id, pinned).cloned()) else {
        return view!{<div class="item card installed"><b>{global.info.display_name()}</b><p>{tr(TextKey::BoundVersionUnavailable)}</p>
          <button class="bindings" on:click=move|_|ui.edit(Edit::RemoveBinding(id.clone()))>{tr(TextKey::RemoveBinding)}</button></div>}.into_any();
    };
    let entry = addon.clone();
    let plugin = addon.info.plugin;
    let mut version = skills::version(&addon);
    let other = addon.version_id() != global.version_id();
    if other {
        version.push_str(tr(TextKey::NonDefaultVersionSuffix));
    }
    let details = id.clone();
    let settings = id.clone();
    let remove = id.clone();
    let owner = agent.id.clone();
    let tools = binding
        .and_then(|b| b.registered.as_ref())
        .unwrap_or(&addon.tools)
        .iter()
        .map(|tool| {
            if binding.is_some_and(|b| b.settings.blocked_tools.contains(tool)) {
                tr(FormatKey::ToolDisabled(tool))
            } else {
                tool.clone()
            }
        })
        .collect::<Vec<_>>();
    let names = addon
        .index
        .iter()
        .map(|i| {
            let suffix = if binding
                .and_then(|b| b.settings.skills.get(&i.name))
                .is_some_and(|s| s.disabled)
            {
                tr(TextKey::OffMarker)
            } else if i.hidden {
                tr(TextKey::NoManualCommand)
            } else {
                ""
            };
            format!("/{}{suffix}", i.name)
        })
        .collect::<Vec<_>>();
    let mut issues = addon
        .index
        .iter()
        .filter(|i| !i.missing.is_empty())
        .map(|i| {
            tr(FormatKey::MissingSkillRequirements {
                name: &i.name,
                missing: &i.missing.join(tr(TextKey::ListSeparator)),
            })
        })
        .collect::<Vec<_>>();
    let missing = !addon.missing.is_empty();
    if missing {
        issues.insert(
            0,
            tr(FormatKey::UnavailableDependencies(
                &addon.missing.join(tr(TextKey::ListSeparator)),
            )),
        );
    }
    let card = ExtensionCard {
        source: ExtensionSource::Market { bound, missing },
        info: addon.info,
        enabled: !enable,
        detail: version,
        issues,
        names,
        tools,
    };
    let toggle = move || {
        if enable && entry.info.plugin {
            ui.edit(Edit::Enable(entry.clone()))
        } else if enable {
            ui.apply(Request::EnableVersion {
                agent: owner.clone(),
                id: entry.id.clone(),
                version: entry.version_id().into(),
            })
        } else {
            ui.apply(Request::Toggle {
                agent: owner.clone(),
                id: entry.id.clone(),
                enable: false,
            })
        }
    };
    let footer = view! {
        <div class="binding-actions">
          <button class="bindings" on:click=move|_|ui.edit(Edit::Binding(settings.clone()))>{if bound{tr(TextKey::BindingSettings)}else{tr(TextKey::AddBinding)}}</button>
          {(bound&&plugin).then(||view!{<button class="bindings" on:click=move|_|ui.edit(Edit::Config(id.clone()))>{tr(TextKey::PluginSettings)}</button>})}
          {bound.then(||view!{<button class="bindings" on:click=move|_|ui.edit(Edit::RemoveBinding(remove.clone()))>{tr(TextKey::RemoveBinding)}</button>})}
        </div>
        <div class="binding-actions global">
          <button class="bindings" on:click=move|_|ui.edit(Edit::Skills(details.clone()))>{tr(TextKey::SkillsAndVersions)}</button>
          {(ui.page.get_untracked()==Route::Market).then(||view!{<button class="bindings" on:click=move|_|ui.edit(Edit::Uninstall(addon.id.clone()))>{icon("delete")}{tr(TextKey::UninstallGlobally)}</button>})}
        </div>
    };
    card.render(ui, toggle, footer)
}

fn listing(ui: Ui, item: Listing, exists: bool, catalog: Catalog) -> impl IntoView {
    let title = heading(&item, exists);
    let summary = item.display_summary();
    let (cli, node) = ui.state.with_untracked(|s| (s.cli, s.node));
    let remote =
        !item.source.starts_with("xihe:") && !std::path::Path::new(&item.source).is_absolute();
    let needs_cli = remote && !cli && (item.plugin || !item.source.starts_with('@'));
    let hint = if item.gateway_only {
        TextKey::GatewayRequired
    } else if needs_cli {
        TextKey::CliMissing
    } else if item.plugin && !node {
        TextKey::NodeMissing
    } else if remote && !cli {
        TextKey::TextOnlyInstall
    } else if remote {
        TextKey::CliInstall
    } else {
        TextKey::NativeInstall
    };
    let action = if item.gateway_only && !exists {
        view! {<span class="gateway-label" title=tr(TextKey::GatewayRequired)>{tr(TextKey::GatewayBuiltin)}</span>}.into_any()
    } else {
        view! {
            <button class="get" disabled=needs_cli&&!exists class:done=exists on:click=move|_|{
                if exists { catalog.select(Tab::Installed) }
                else { ui.edit(Edit::Install(item.clone())) }
            }>{icon(if exists{"check"}else{"plus"})}{if exists{tr(TextKey::Installed)}else{tr(TextKey::Install)}}</button>
        }
        .into_any()
    };
    view! {<div class="item card">
        <div class="cardhead">{title}{action}</div>
        {(!exists).then(||view!{<small>{tr(hint)}</small>})}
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

    fn tabs(self, ui: Ui, vertical: bool) -> impl IntoView {
        [
            (Tab::All, TextKey::All, "store"),
            (Tab::Skills, TextKey::Skills, "skill"),
            (Tab::Plugins, TextKey::Plugin, "plug"),
            (Tab::Installed, TextKey::Installed, "pack"),
        ]
        .into_iter()
        .map(|(tab,title,glyph)| {
            let active = move || self.tab.get() == tab;
            view! {
                <button class:current=active aria-current=move||active().then_some("page")
                    on:click=move|_|{self.select(tab);ui.mobile.set(false)}>
                    {vertical.then(||icon(glyph))}{tr(title)}
                    {(tab==Tab::Installed).then(||view!{<small>{move||ui.state.with(|s|s.data.addons.len())}</small>})}
                </button>
            }
        })
        .collect_view()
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

    // Each category owns its cursor, including when both are shown together.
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
                            let error = i18n::message(&error);
                            let kind = if plugin {
                                tr(TextKey::Plugin)
                            } else {
                                tr(TextKey::Skills)
                            };
                            state.warning = tr(FormatKey::CatalogLoadFailed {
                                kind,
                                error: &error,
                            });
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
            rows.sort_by_cached_key(|(l, _)| l.display_name().to_lowercase());
        }
        rows
    }

    fn installed_cards(self, ui: Ui, bound_only: bool) -> AnyView {
        let agent = ui.current();
        let q = self.query.get().trim().to_lowercase();
        let mut addons = ui.state.with(|s| s.data.addons.clone());
        addons.retain(|a| {
            (!bound_only || agent.bindings.contains_key(&a.id))
                && (a.info.matches(&q) || a.skills.iter().any(|n| n.to_lowercase().contains(&q)))
        });
        if self.by_name.get() {
            addons.sort_by_cached_key(|a| a.info.display_name().to_lowercase());
        }
        if addons.is_empty() {
            return view! {<div class="blank">{tr(TextKey::NoInstalledMatches)}</div>}.into_any();
        }
        addons
            .into_iter()
            .map(|a| installed(ui, a, &agent))
            .collect_view()
            .into_any()
    }
}

#[component]
pub(super) fn Market(ui: Ui) -> impl IntoView {
    let c = Catalog::new(ui);
    let bound_only = RwSignal::new(false);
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
      <sidebar::SectionLinks ui>{c.tabs(ui,true)}</sidebar::SectionLinks>
      <section class="scroll" id="market" node_ref=scroll on:scroll=move|_|{
          if let Some(el) = scroll.get_untracked()
              && el.scroll_top()>0 && el.scroll_height()-el.scroll_top()-el.client_height()<440 {
              more();
          }
      }><div class="content">
        <div class="hero">
          <div><h2>{tr(TextKey::Marketplace)}</h2><p class="cut">{move||tr(FormatKey::MarketplaceFor(&ui.current().display_name()))}</p></div>
          <div class="stack" aria-hidden="true" inner_html=include_str!("stack.svg")></div>
        </div>
        <div class="fields">
          <form class="find" on:submit=move|e|{e.prevent_default();c.search()}>
            <button type="submit" title=tr(TextKey::Search) aria-label=tr(TextKey::Search)>{icon("search")}</button>
            <input id="market-search" type="search" aria-label=tr(TextKey::SearchExtensions)
              placeholder=move||if c.tab.get()==Tab::Installed{tr(TextKey::SearchInstalledExtensions)}else{tr(TextKey::SearchCatalog)}
              prop:value=move||c.query.get() on:input=move|e|c.reset(event_target_value(&e))/>
            <kbd>"⌘ K"</kbd>
          </form>
          <button class="import" on:click=move|_|ui.edit(Edit::Local)>{icon("plus")}{tr(TextKey::LocalImport)}</button>
        </div>
        <div class="tabs">
          {c.tabs(ui,false)}
          <span></span><button class="sort" on:click=move|_|c.by_name.update(|v|*v = !*v)>{move||if c.by_name.get(){tr(TextKey::SortByName)}else{tr(TextKey::SortRecommended)}}{icon("down")}</button>
        </div>
        <Show when=move||c.tab.get()!=Tab::Installed fallback=move||view!{<div class="catalog-status">
          <span>{move||{let a=ui.current();tr(FormatKey::MarketplaceBindings { scope: if bound_only.get(){tr(TextKey::CurrentBindings)}else{tr(TextKey::GlobalSkillLibrary)}, agent: &a.display_name(), bound: a.bindings.len(), enabled: a.addons.len() })}}</span>
          <button aria-pressed=move||bound_only.get().to_string() on:click=move|_|bound_only.update(|v|*v = !*v)>{move||if bound_only.get(){tr(TextKey::ViewGlobalSkillLibrary)}else{tr(TextKey::CurrentBindingsOnly)}}</button>
        </div><div class="cards">{move||c.installed_cards(ui,bound_only.get())}</div>}>
          <div class="catalog-status">
            <span>{move||if c.local.with(Option::is_none) {tr(TextKey::ReadingExtensions).to_string()}
                else if c.online_only.get(){tr(FormatKey::ClawHubCount(total()))}
                else if typed(){tr(FormatKey::MatchCount(total()))}
                else if !c.remote.with(Vec::is_empty){tr(FormatKey::CombinedCatalogCount(total()))}
                else{tr(FormatKey::LocalCount(total()))}}</span>
            <button on:click=move|_|{
                if c.online_only.get(){c.online_only.set(false);c.visible.set(BATCH)}
                else{c.search()}
            }>{move||if c.online_only.get(){tr(TextKey::BackToLocal)}else if typed(){tr(TextKey::SearchClawHub)}else{tr(TextKey::BrowseClawHub)}}</button>
          </div>
          <Show when=move||!ui.state.with(|s|s.cli)&&c.active().any(|f|f.started)>
            <p class="search-status">{tr(TextKey::ClawHubCliRequired)}</p>
          </Show>
          <div class="cards">
            <For each=move||rows.with(|list| list.iter().take(c.visible.get()).cloned().collect::<Vec<_>>())
                 key=|(item,exists)| (item.plugin,item.source.clone(),item.icon.clone(),*exists)
                 children=move|(item,exists)| listing(ui,item,exists,c)/>
          </div>
          <div class="catalog-footer" role="status">
            {move||{
                if c.local.with(Option::is_none){return ().into_any()}
                if pending(){return view!{<span>{tr(TextKey::LoadingClawHub)}</span>}.into_any()}
                let message = error();
                if !message.is_empty(){return view!{<span>{message}</span><button on:click=move|_|c.fetch(Fetch::Retry)>{tr(TextKey::Retry)}</button>}.into_any()}
                if total()>c.visible.get() || (!typed() && c.active().any(|f|f.accepts(Fetch::Next))){
                    return view!{<button on:click=move|_|more()>{if total()>c.visible.get(){tr(TextKey::LoadMore)}else{tr(TextKey::LoadMoreClawHub)}}</button>}.into_any()
                }
                let text=if c.active().any(|f|f.limited){tr(TextKey::SearchLimit)}
                    else if total()==0 && local_filter(){tr(TextKey::NoLocalMatches)}
                    else if total()==0{tr(TextKey::NoMatches)}
                    else{tr(TextKey::AllResultsShown)};
                view!{<span>{text}</span>}.into_any()
            }}
          </div>
        </Show>
      </div></section>
    }
}
