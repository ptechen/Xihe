//! Route each protocol operation explicitly. Mutations return a fresh snapshot by default.
mod catalog;
mod content;
mod model;
use super::*;

impl Workspace {
    /// Handle a trusted local request. Remote payloads must go through their own authorization paths.
    pub async fn dispatch(self: &Arc<Self>, request: Request) -> Result<Value> {
        let (request, focus) = match request {
            Request::View {
                request,
                room,
                runtime,
            } => {
                let request = match *request {
                    Request::Devices { .. } => {
                        return Err("不支持嵌套工作台操作".into());
                    }
                    Request::Changes { .. } if !runtime.is_empty() && runtime != self.runtime => {
                        Request::Load
                    }
                    request => request,
                };
                (request, Some(room))
            }
            request => (request, None),
        };
        match request {
            Request::View { .. } => return Err("不支持嵌套工作台操作".into()),
            Request::Observe { room, since } => {
                let mut remaining = 10;
                loop {
                    let update = {
                        let mut state = self.lock()?;
                        state
                            .running
                            .get_mut(&room)
                            .map_or(Progress::Done, |session| session.observe(since.as_deref()))
                    };
                    if update != Progress::Idle || remaining == 0 {
                        return Ok(json!(update));
                    }
                    remaining -= 1;
                    tokio::time::sleep(std::time::Duration::from_millis(180)).await;
                }
            }
            Request::OpenArtifact { room, id } => {
                return self.artifact_url(room, id).await.map(Value::String);
            }
            Request::Video { action } => {
                use xihe_video::Projects;
                let catalog = xihe_video::Catalog::new(&self.root);
                let reply = tokio::task::spawn_blocking(move || catalog.execute(action))
                    .await
                    .map_err(|e| e.to_string())??;
                return Ok(json!(reply));
            }
            Request::TestPush { peer } => {
                self.test_push(&peer).await?;
                return Ok(Value::Null);
            }
            Request::WechatBind { code, pin } => return Channel::wechat_bind(&code, &pin).await,
            Request::ExtractDocument { name, data } => {
                return Self::extract_document(name, data).await;
            }
            Request::RoomPage { ids } => {
                if ids.len() > history::PAGE_SIZE {
                    return Err(format!("每次最多读取 {} 个会话", history::PAGE_SIZE));
                }
                let rooms = self.page(&self.lock()?.saved.data.rooms, &ids)?;
                return Ok(json!(rooms));
            }
            Request::SearchRooms { query } => {
                return Ok(json!(
                    self.library()?.search(&query).map_err(|e| e.to_string())?
                ));
            }
            Request::Changes { revision } if revision == self.version() => {
                // A file manager can change skills without notifying the host.
                drop(self.skill_state()?);
                if revision == self.version() {
                    return Ok(Value::Null);
                }
            }
            Request::Changes { .. } => (),
            Request::Hook {
                agent,
                model,
                enabled,
            } => return self.hook(agent, model, enabled).await,
            Request::Diagnose => return self.diagnose(),
            Request::PreviewSchedule { calendar } => {
                let mut time = jobs::now();
                let mut preview = vec![];
                for _ in 0..3 {
                    time = calendar.after(time)?;
                    preview.push(time)
                }
                return Ok(json!(preview));
            }
            Request::Grant { target, enabled } => self.allow_route(target, enabled, false)?,
            Request::RetryDelivery { id } => self.retry_delivery(&id)?,
            Request::CheckModel { id } => {
                let (model, key) = {
                    let s = self.lock()?;
                    (s.model(&id)?.clone(), s.keys.get(&id).cloned())
                };
                return model.probe(key).await;
            }
            Request::Remember { id, enabled } => self.remember(&id, enabled)?,
            Request::PrimaryChannel { id } => self.primary(&id)?,
            Request::DisconnectChannel { id } => self.disconnect(&id)?,
            Request::Devices { action } => return self.devices(action),
            Request::ToggleWorkspaceSkill {
                agent,
                folder,
                enable,
            } => self.toggle_folder(&agent, &folder, enable)?,
            Request::ReadAgentFile { agent, file } => {
                return self.read_document(&agent, &file).map(|doc| json!(doc));
            }
            Request::SaveAgentFile {
                agent,
                file,
                previous,
                body,
            } => {
                self.save_document(&agent, &file, &previous, &body)?;
            }
            Request::Evaluate {
                agent,
                model,
                items,
            } => {
                return tokio::time::timeout(
                    std::time::Duration::from_secs(450),
                    self.evaluate(agent, model, items),
                )
                .await
                .map_err(|_| "评测超时")?;
            }
            Request::Growth { model } => {
                return self
                    .lock()?
                    .task_board(&self.board_root()?, &model, &self.market)?
                    .growth()
                    .map_err(|e| e.to_string());
            }
            Request::Board { model, action } => return self.board(&model, action),
            Request::Desk {
                agent,
                model,
                action,
            } => self.configure(&agent, &model, action).await?,
            Request::ImportMcp { config } => return Ok(json!(self.market.import_mcp(&config)?)),
            Request::InspectMcp { server } => {
                return Ok(json!(self.market.inspect_mcp(&server).await?));
            }
            Request::AuthorizeMcp { server } => {
                return Ok(json!(self.market.authorize_mcp(server).await?));
            }
            Request::ForgetMcp { credential } => {
                self.market.forget_mcp(&credential)?;
                return Ok(Value::Null);
            }
            Request::DecideMcp {
                room,
                id,
                allow,
                remember,
            } => {
                self.lock()?
                    .running
                    .get(&room)
                    .ok_or("请求已结束")?
                    .decide(&id, allow, remember)?;
                return Ok(Value::Null);
            }
            Request::ProbeMcp { entry } => return Ok(json!(self.market.discover(&entry).await?)),
            Request::RetryTeam { room, index } => return self.retry_team(room, index),
            Request::RunTask { agent, model, plan } => {
                return self.start(agent, String::new(), plan, Origin::Manual(model));
            }
            Request::Channel {
                agent,
                model,
                service,
                secret,
                chat,
            } => self.channel(agent, model, service, secret, chat)?,
            Request::InspectEvolution { model } => {
                let model = self.lock()?.model(&model)?.clone();
                return Ok(json!(model.inspect_weights()?));
            }
            Request::Evolution { model, action } => self.evolve(&model, action).await?,
            Request::Review {
                room,
                index,
                review,
            } => self.review_turn(room, index, review).await?,
            Request::Delete { kind, id } if kind == "model" => self.delete_model(id).await?,
            Request::Toggle {
                agent,
                id,
                enable: true,
            } => self.enable(agent, id, None).await?,
            Request::EnableVersion { agent, id, version } => {
                self.enable(agent, id, Some(version)).await?
            }
            Request::Toggle {
                agent,
                id,
                enable: false,
            } => self.detach(agent, id, false)?,
            Request::Unbind { agent, id } => self.detach(agent, id, true)?,
            Request::SetBinding {
                agent,
                id,
                version,
                settings,
            } => self.set_binding(agent, id, version, settings)?,
            Request::Configure {
                agent,
                id,
                version,
                config,
            } => self.configure_plugin(agent, id, version, config)?,
            Request::CheckUpdate { id, rollback } => return self.check_update(id, rollback).await,
            Request::ApplyUpdate { id, token } => self.apply_update(&id, &token)?,
            Request::RefreshAddon { id } => self.refresh_addon(&id).await?,
            Request::PublishSkill {
                agent,
                model,
                id,
                revision,
            } => self.publish_skill(&agent, &model, &id, revision).await?,
            Request::ExportSkill {
                source,
                destination,
            } => self.export_skill(source, &destination)?,
            Request::Load => self.refresh_profiles(&[])?,
            Request::Search {
                plugin,
                query,
                cursor,
            } => {
                return Ok(json!(
                    self.market
                        .search(plugin, &query, cursor.as_deref())
                        .await?
                ));
            }
            Request::Local => {
                let market = self.market.clone();
                return tokio::task::spawn_blocking(move || json!(market.local()))
                    .await
                    .map_err(|_| "读取本机扩展失败".into());
            }
            Request::ExtensionIcon { source, plugin } => {
                return self.extension_icon(source, plugin).await;
            }
            Request::Install {
                source,
                plugin,
                trusted,
                icon,
            } => {
                self.install_extension(source, plugin, trusted, icon)
                    .await?
            }
            Request::Vision {
                mode,
                agent,
                room,
                text,
                image,
            } => return self.start_vision(agent, room, text, image, mode),
            Request::Send {
                agent,
                room,
                text,
                mode,
            } => {
                return self.start(
                    agent,
                    room,
                    Plan {
                        text,
                        ..Default::default()
                    },
                    Origin::Chat(mode),
                );
            }
            Request::Status { room } => {
                let s = self.lock()?;
                return Ok(if let Some(run) = s.running.get(&room) {
                    json!(run.progress())
                } else {
                    Value::Null
                });
            }
            Request::StopBranch { room, peer } => {
                self.lock()?
                    .running
                    .get(&room)
                    .ok_or("任务已结束")?
                    .stop_branch(&peer)?;
                return Ok(Value::Null);
            }
            Request::Stop { room } => {
                if let Some(run) = self.lock()?.running.get_mut(&room) {
                    run.stop();
                }
                return Ok(Value::Null);
            }
            change @ (Request::Background { .. }
            | Request::SaveAgent { .. }
            | Request::SaveModel { .. }
            | Request::RateSkill { .. }
            | Request::Learning { .. }
            | Request::Delete { .. }) => self.change(change)?,
        }
        self.snapshot_for(focus.as_deref())
    }
}
