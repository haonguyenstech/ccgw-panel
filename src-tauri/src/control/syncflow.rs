//! Sync (claude.ai -> gateway Desktop) and handoff (gateway -> claude.ai), as commands.

use super::desktop;
use super::sync::*;
use super::{block_on, has, say, Res};
use crate::core;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

type R<T> = Result<T, String>;

fn state_file() -> PathBuf {
    core::home_dir().join("sync.json")
}

/// Which claude.ai chats and projects became which gateway ones, and what was handed off.
fn load_state() -> R<Value> {
    let mut s: Value = super::read_object(&state_file())?.into();
    for k in ["conversations", "projects"] {
        if !s[k].is_object() {
            s[k] = json!({});
        }
    }
    Ok(s)
}

fn save_state(s: &Value) -> R<()> {
    write_json(&state_file(), s)
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}")
}

/// Everything new on claude.ai: chats, Cowork tasks, projects and skills.
pub fn sync(args: &[String]) -> Res {
    say!("Đang đọc claude.ai bằng phiên đăng nhập của bản Official…", "Reading claude.ai through the official Desktop's sign-in…");
    if has(args, "--list") {
        return block_on(async {
            let api = ClaudeAi::official().await?;
            let r = fetch_remote(&api).await?;
            for p in &r.projects {
                let id = p["uuid"].as_str().unwrap_or("");
                println!("{} {} {}", in_group(&r.convs, &r.projects, id).len(), in_group(&r.tasks, &r.projects, id).len(), p["name"].as_str().unwrap_or(""));
            }
            println!("{} {} -", in_group(&r.convs, &r.projects, OUTSIDE).len(), in_group(&r.tasks, &r.projects, OUTSIDE).len());
            Ok(())
        });
    }
    let r = block_on(sync_run())?;
    say!(format!("✓ {}", r.message), format!("✓ {}", r.message_en));
    Ok(())
}

/// Chats from claude.ai that were carried on in the gateway, and skills added there.
pub fn handoff(args: &[String]) -> Res {
    say!("Đang đọc claude.ai bằng phiên đăng nhập của bản Official…", "Reading claude.ai through the official Desktop's sign-in…");
    let list_only = has(args, "--list");
    let r = block_on(handoff_run(list_only, !has(args, "--no-brief")))?;
    if list_only {
        return Ok(());
    }
    for e in &r.errors {
        say!(format!("! {e}"), format!("! {e}"));
    }
    for x in &r.results {
        say!(format!("  {} → {}", x.title, x.project_name), format!("  {} → {}", x.title, x.project_name));
    }
    if r.results.is_empty() && r.skills_added == 0 {
        if !r.errors.is_empty() {
            return Err(r.errors[0].clone());
        }
        say!("Không có gì để handoff: chưa có chat nào từ claude.ai được làm tiếp ở bản Gateway", "Nothing to hand off: no chat from claude.ai was carried on in the gateway");
        return Ok(());
    }
    if let [one] = r.results.as_slice() {
        if core::copy_to_clipboard(&one.starter).is_ok() {
            say!("✓ Đã handoff. Câu mở đầu đã sao chép, dán vào chat mới trong project đó", "✓ handed off. The opening line is copied: paste it into a new chat in that project");
            return Ok(());
        }
    }
    say!(format!("✓ Đã handoff {} chat, {} skill", r.results.len(), r.skills_added), format!("✓ handed off {} chats, {} skills", r.results.len(), r.skills_added));
    Ok(())
}

struct Remote { convs: Vec<Value>, projects: Vec<Value>, tasks: Vec<Value>, tasks_error: Option<String> }

/// Chats, projects and Cowork tasks (in the chat shape, with the raw task under "task").
async fn fetch_remote(api: &ClaudeAi) -> R<Remote> {
    let (convs, projects, tasks) = tokio::join!(api.conversations(), api.projects(), api.cowork_sessions());
    let (tasks, tasks_error) = match tasks { Ok(t) => (t, None), Err(e) => (vec![], Some(e.message)) };
    let tasks = tasks.into_iter().map(|t| json!({"uuid": t["id"], "name": t["title"].as_str().unwrap_or("Cowork task"), "created_at": t["created_at"],
        "updated_at": t["updated_at"].as_str().or(t["created_at"].as_str()), "project_uuid": t["chat_project_id"].as_str().and_then(|p| tagged_uuid("claude_proj", p)), "task": t})).collect();
    Ok(Remote { convs: convs?, projects: projects?, tasks, tasks_error })
}

fn in_group<'a>(list: &'a [Value], projects: &[Value], id: &str) -> Vec<&'a Value> {
    list.iter().filter(|c| if id == OUTSIDE {
        c["project_uuid"].as_str().is_none_or(|p| !projects.iter().any(|x| x["uuid"] == p))
    } else { c["project_uuid"] == id }).collect()
}

async fn account_skills(api: &ClaudeAi, store: &Store) -> Vec<Value> {
    let list = match api.skills().await {
        Ok(s) => s,
        Err(_) => official_skills(&official_dir()).into_iter().map(|(n, d)| json!({"name": n, "dir": d.display().to_string()})).collect(),
    };
    list.into_iter().filter(|s| s["name"].as_str().is_some_and(|n| !store.builtin.contains(n))).collect()
}

#[derive(Default)]
struct SyncReport { added: usize, updated: usize, kept: usize, spaces: usize, skills: usize, failed_tasks: usize, message: String, message_en: String }

async fn sync_run() -> R<SyncReport> {
    let api = ClaudeAi::official().await?;
    let store = gateway_store(&desktop::gateway_dir()?)?;
    let remote = fetch_remote(&api).await?;
    let mut state = load_state()?;

    let mut picked: Vec<String> = remote.projects.iter().filter_map(|p| p["uuid"].as_str().map(String::from)).collect();
    picked.extend([OUTSIDE.to_string(), SKILLS.to_string()]);
    if let Some(e) = &remote.tasks_error {
        say!(format!("! Không đọc được Cowork task: {e}"), format!("! could not list the Cowork tasks: {e}"));
    }

    // Everything is fetched first, so the gateway Desktop is closed only for the write.
    let mut spaces: Vec<(Value, Vec<Value>)> = Vec::new();
    for p in remote.projects.iter().filter(|p| picked.iter().any(|x| p["uuid"] == x.as_str())) {
        let id = p["uuid"].as_str().unwrap_or("");
        let mut full = p.clone();
        if let Ok(detail) = api.project(id).await { if let (Some(a), Some(b)) = (full.as_object_mut(), detail.as_object()) { for (k, v) in b { a.insert(k.clone(), v.clone()); } } }
        spaces.push((full, api.docs(id).await.unwrap_or_default()));
    }
    let mut chosen: Vec<&Value> = Vec::new();
    for id in &picked {
        if id == SKILLS { continue; }
        if id != OUTSIDE && !remote.projects.iter().any(|p| p["uuid"] == id.as_str()) { continue; }
        chosen.extend(in_group(&remote.convs, &remote.projects, id));
        chosen.extend(in_group(&remote.tasks, &remote.projects, id));
    }
    let changed: Vec<&Value> = chosen.into_iter().filter(|c| {
        let rec = &state["conversations"][c["uuid"].as_str().unwrap_or("")];
        !(rec.is_object() && session_exists(&store, rec) && rec["updatedAt"] == c["updated_at"])
    }).collect();
    let task_dirs = if changed.iter().any(|c| c["task"].is_object()) { official_task_folders(&official_dir()) } else { HashMap::new() };
    let mut todo: Vec<(Value, Vec<String>)> = Vec::new();
    let mut report = SyncReport::default();
    for c in &changed {
        let id = c["uuid"].as_str().unwrap_or("");
        if !c["task"].is_object() { todo.push((api.conversation(id).await?, vec![])); continue; }
        match api.cowork_events(id).await {
            Ok(events) => {
                let conv = cowork_conversation(&c["task"], &events);
                if conv["chat_messages"].as_array().is_some_and(|m| !m.is_empty()) {
                    let key = id.trim_start_matches("session_").trim_start_matches("cse_");
                    todo.push((conv, task_dirs.get(key).cloned().unwrap_or_default()));
                }
            }
            Err(_) => report.failed_tasks += 1,
        }
    }

    // Skills arrive as .skill zips, unpacked next to each other.
    let skill_tmp = std::env::temp_dir().join(format!("ccgw-skills-{}", uuid::Uuid::new_v4().simple()));
    let mut skill_dirs: Vec<(String, PathBuf)> = Vec::new();
    if picked.iter().any(|p| p == SKILLS) {
        let skills = account_skills(&api, &store).await;
        fs::create_dir_all(&skill_tmp).map_err(|e| e.to_string())?;
        for sk in &skills {
            if let Some(dir) = sk["dir"].as_str() { let _ = native_copy(Path::new(dir), &skill_tmp.join(sk["name"].as_str().unwrap_or("skill"))); }
            else if let Some(id) = sk["id"].as_str() { if let Ok(zip) = api.download_skill(id).await { let _ = unzip_skill(&zip, &skill_tmp); } }
        }
        skill_dirs = fs::read_dir(&skill_tmp).map(|r| r.filter_map(Result::ok).filter(|e| e.path().join("SKILL.md").exists())
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).collect()).unwrap_or_default();
    }

    if todo.is_empty() && spaces.is_empty() && skill_dirs.is_empty() {
        state["lastSync"] = json!(now_iso());
        save_state(&state)?;
        let _ = fs::remove_dir_all(&skill_tmp);
        report.message = "Đã đồng bộ, không có gì mới trên claude.ai".into();
        report.message_en = "already in sync, nothing new on claude.ai".into();
        return Ok(report);
    }

    // Desktop rewrites its project list while running: close it for the write.
    let restart = desktop::quit(false);
    let write = (|| -> R<()> {
        let mut made: HashMap<String, Space> = HashMap::new();
        for (project, docs) in &spaces {
            let uuid = project["uuid"].as_str().unwrap_or("").to_string();
            let s = write_space(&store, project, docs, state["projects"][&uuid].as_str())?;
            state["projects"][&uuid] = json!(s.id);
            made.insert(uuid, s);
            report.spaces += 1;
        }
        for (conv, folders) in &todo {
            let uuid = conv["uuid"].as_str().unwrap_or("").to_string();
            let prev = state["conversations"][&uuid].clone();
            let mut sid = None;
            if prev.is_object() && session_exists(&store, &prev) {
                if session_untouched(&store, &prev) {
                    remove_session(&store, prev["session"].as_str().unwrap_or(""));
                    sid = prev["session"].as_str().map(|s| s.trim_start_matches("local_").to_string());
                    report.updated += 1;
                } else { report.kept += 1; } // continued in the gateway: copied again alongside
            } else { report.added += 1; }
            let space = conv["project_uuid"].as_str().and_then(|p| made.get(p));
            let mut rec = write_session(&store, conv, sid, space, folders)?;
            if !folders.is_empty() || conv["uuid"].as_str().is_some_and(|u| u.starts_with("session_")) { rec["kind"] = json!("cowork"); }
            state["conversations"][&uuid] = rec;
        }
        if !skill_dirs.is_empty() { install_skills(&store, &skill_dirs, env!("CARGO_PKG_VERSION"))?; report.skills = skill_dirs.len(); }
        state["lastSync"] = json!(now_iso());
        save_state(&state)
    })();
    if restart { desktop::open_gateway(); }
    let _ = fs::remove_dir_all(&skill_tmp);
    write?;
    let parts: Vec<String> = [
        (report.added > 0).then(|| format!("thêm {}", plural(report.added, "chat"))),
        (report.updated > 0).then(|| format!("cập nhật {}", report.updated)),
        (report.kept > 0).then(|| format!("{} chat đã làm tiếp trong gateway được chép thêm bản mới", report.kept)),
        (report.spaces > 0).then(|| plural(report.spaces, "project")),
        (report.skills > 0).then(|| plural(report.skills, "skill")),
        (report.failed_tasks > 0).then(|| format!("{} Cowork task chưa đọc được, sync lại để thử tiếp", report.failed_tasks)),
    ].into_iter().flatten().collect();
    report.message = format!("Đã sync từ claude.ai: {}.", if parts.is_empty() { "đã làm mới project".into() } else { parts.join(", ") });
    report.message_en = format!("synced from claude.ai: {} chats added, {} updated, {} copied again, {} projects, {} skills", report.added, report.updated, report.kept, report.spaces, report.skills);
    Ok(report)
}

fn native_copy(from: &Path, to: &Path) -> R<()> {
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for e in fs::read_dir(from).map_err(|e| e.to_string())?.filter_map(Result::ok) {
        if e.path().is_dir() { native_copy(&e.path(), &to.join(e.file_name()))?; } else { fs::copy(e.path(), to.join(e.file_name())).map_err(|e| e.to_string())?; }
    }
    Ok(())
}

// ---------------------------------------------------------------- handoff: gateway → claude.ai

fn same_name(a: &str, b: &str) -> bool {
    let norm = |x: &str| x.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    norm(a) == norm(b)
}

fn instructions_of(space: &Value) -> String {
    if let Some(i) = space["instructions"].as_str().filter(|i| !i.trim().is_empty()) { return i.to_string(); }
    space["folders"].as_array().cloned().unwrap_or_default().iter()
        .find_map(|f| f["path"].as_str().and_then(|p| fs::read_to_string(Path::new(p).join("Project instructions.md")).ok())).unwrap_or_default()
}

/// Where a gateway chat goes on claude.ai: an existing project id, or a project to find or create by key/name.
#[derive(Clone)]
enum Target { Id(String, String), Key { key: String, name: String, instructions: String } }
impl Target { fn name(&self) -> &str { match self { Target::Id(_, n) | Target::Key { name: n, .. } => n } } }

struct Item { s: GSession, from: Option<(String, Value)>, conv: Option<Value>, target: Target, pending: bool }

fn handoff_items(store: &Store, state: &Value, remote_projects: &[Value], convs: &HashMap<String, Value>) -> Vec<Item> {
    let copied: HashMap<String, (String, Value)> = state["conversations"].as_object().cloned().unwrap_or_default().into_iter()
        .filter_map(|(conv, rec)| Some((rec["session"].as_str()?.to_string(), (conv, rec)))).collect();
    let spaces = gateway_spaces(store);
    let origin: HashMap<String, String> = state["projects"].as_object().cloned().unwrap_or_default().into_iter().filter_map(|(remote, space)| Some((space.as_str()?.to_string(), remote))).collect();
    let remote_name = |id: &str| remote_projects.iter().find(|p| p["uuid"] == id).and_then(|p| p["name"].as_str()).map(String::from);
    let done = &state["handoff"];
    gateway_sessions(store).into_iter().filter_map(|s| {
        let from = copied.get(&s.session).cloned();
        if from.as_ref().is_some_and(|(_, rec)| session_untouched(store, rec)) { return None; } // claude.ai already has it all
        let conv = from.as_ref().and_then(|(c, _)| convs.get(c)).cloned();
        let sp = s.space_id.as_ref().and_then(|id| spaces.iter().find(|x| x["id"] == id.as_str()));
        let target = match conv.as_ref().and_then(|c| c["project_uuid"].as_str()).and_then(|p| remote_name(p).map(|n| (p.to_string(), n))) {
            Some((id, name)) => Target::Id(id, name),
            None => match sp {
                Some(sp) => {
                    let key = sp["id"].as_str().unwrap_or("").to_string();
                    let name = origin.get(&key).and_then(|r| remote_name(r)).or_else(|| state["toOfficial"]["projects"][&key].as_str().and_then(remote_name)).unwrap_or_else(|| sp["name"].as_str().unwrap_or("Project").into());
                    Target::Key { key, name, instructions: instructions_of(sp) }
                }
                None => Target::Key { key: OUTSIDE.into(), name: state["toOfficial"]["projects"][OUTSIDE].as_str().and_then(remote_name).unwrap_or_else(|| GATEWAY_CHATS.into()), instructions: String::new() },
            },
        };
        let pending = done[&s.session]["size"].as_u64() != Some(s.size);
        Some(Item { s, from, conv, target, pending })
    }).collect()
}

/// The handoff note, by the same Claude Code login: no tools, no settings, its own system prompt, a fixed empty dir.
async fn write_brief(system: &str, user: &str, model: &str) -> R<String> {
    let dir = core::home_dir().join("handoff");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let chosen = std::env::var("CCGW_HANDOFF_CLAUDE").ok().or_else(|| core::read_config().get("claudePath").and_then(Value::as_str).map(String::from));
    let (program, prefix) = core::find_claude(chosen.as_deref().filter(|s| !s.is_empty())).ok_or("Chưa cài Claude Code (claude)")?;
    let mut cmd = core::quiet(program);
    cmd.args(prefix).env("PATH", core::login_path());
    let mut child = tokio::process::Command::from(cmd)
        .args(["-p", "--model", model, "--output-format", "text", "--system-prompt", system, "--tools=", "--setting-sources=", "--strict-mcp-config", "--no-session-persistence"])
        .env_remove("CLAUDECODE").current_dir(&dir)
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped())
        .kill_on_drop(true).spawn().map_err(|e| format!("Không chạy được Claude Code: {e}"))?;
    let mut stdin = child.stdin.take().unwrap();
    let user = user.to_string();
    tokio::spawn(async move { let _ = stdin.write_all(user.as_bytes()).await; });
    let out = tokio::time::timeout(Duration::from_secs(300), child.wait_with_output()).await
        .map_err(|_| "Claude Code viết ghi chú quá 5 phút".to_string())?.map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || text.is_empty() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(err.lines().last().map(String::from).filter(|s| !s.is_empty()).unwrap_or(if text.is_empty() { format!("claude thoát với mã {}", out.status) } else { text }));
    }
    Ok(text)
}

struct HandoffResult { title: String, project_name: String, starter: String }

#[derive(Default)]
struct HandoffReport { results: Vec<HandoffResult>, skills_added: usize, errors: Vec<String> }

async fn handoff_run(list_only: bool, brief: bool) -> R<HandoffReport> {
    let model = "sonnet".to_string();
    let store = gateway_store(&desktop::gateway_dir()?)?;
    let api = ClaudeAi::official().await?;
    let (projects, convs) = tokio::join!(api.projects(), api.conversations());
    let (mut projects, convs) = (projects?, convs?);
    let convs: HashMap<String, Value> = convs.into_iter().filter_map(|c| Some((c["uuid"].as_str()?.to_string(), c))).collect();
    let mut state = load_state()?;
    for k in ["handoff"] { if !state[k].is_object() { state[k] = json!({}); } }
    if !state["toOfficial"].is_object() { state["toOfficial"] = json!({"projects": {}, "chats": {}, "skills": []}); }
    if !state["toOfficial"]["projects"].is_object() { state["toOfficial"]["projects"] = json!({}); }
    if !state["toOfficial"]["skills"].is_array() { state["toOfficial"]["skills"] = json!([]); }
    let items = handoff_items(&store, &state, &projects, &convs);
    let mut report = HandoffReport { ..Default::default() };
    let origin: HashMap<String, String> = state["projects"].as_object().cloned().unwrap_or_default().into_iter().filter_map(|(r, s)| Some((s.as_str()?.to_string(), r))).collect();

    if list_only {
        for it in &items {
            println!("{} {} {} -> {}", &it.s.session[6..14.min(it.s.session.len())], if it.pending { "new" } else { "done" }, if it.from.is_some() { "continued" } else { "gateway" }, it.target.name());
        }
        return Ok(report);
    }

    let mut notes: Vec<String> = Vec::new();
    for it in items.into_iter().filter(|it| it.pending && it.from.is_some()) {
        let s = &it.s;
        let step = async {
            // Copies made before leaf records end at their last claude.ai answer, plus an unanswered question.
            let last_human = match &it.from { Some((conv, rec)) if rec["leaf"].is_null() => api.conversation(conv).await.ok().and_then(|c| unanswered_question(&c)), _ => None };
            let turns = read_turns(s);
            let (before, after) = if it.from.is_some() || turns.iter().any(|x| x.claude_ai) { continued_turns(&turns, it.from.as_ref().map(|f| &f.1), last_human.as_deref()) } else { (vec![], turns.clone()) };
            if after.is_empty() { notes.push(format!("{}: không có gì mới sau phần từ claude.ai, bỏ qua", s.title)); return Ok::<Option<HandoffResult>, String>(None); }
            let facts = handoff_facts(s, &after);
            let note = if brief {
                let (sys, user) = brief_prompt(&s.title, &before, &after, &facts);
                match write_brief(&sys, &user, &model).await { Ok(n) => Some(n), Err(e) => { notes.push(format!("Không viết được ghi chú cho \"{}\": {e} (vẫn gửi transcript)", s.title)); None } }
            } else { None };
            let project = match &it.target {
                Target::Id(id, _) => id.clone(),
                Target::Key { key, name, instructions } => {
                    let exists = |id: &str| projects.iter().any(|p| p["uuid"] == id);
                    if let Some(id) = origin.get(key).filter(|id| exists(id)) { id.clone() }
                    else if let Some(id) = state["toOfficial"]["projects"][key].as_str().filter(|id| exists(id)) { id.to_string() }
                    else if let Some(p) = projects.iter().find(|p| same_name(p["name"].as_str().unwrap_or(""), name)) {
                        let id = p["uuid"].as_str().unwrap_or("").to_string();
                        state["toOfficial"]["projects"][key] = json!(id);
                        id
                    } else {
                        let p = api.create_project(name, "From the gateway Claude Desktop (Claude Code), copied by CCGW Panel.").await.map_err(String::from)?;
                        let id = p["uuid"].as_str().unwrap_or("").to_string();
                        if !instructions.is_empty() { let _ = api.set_instructions(&id, instructions).await; }
                        state["toOfficial"]["projects"][key] = json!(id);
                        projects.push(p);
                        id
                    }
                }
            };
            let name = handoff_doc_name(s);
            // The new note goes in before old ones go, so a failed upload leaves the last note in place.
            let doc = api.add_doc(&project, &name, &handoff_doc(s, it.conv.as_ref(), &after, &facts, note.as_deref(), &model)).await.map_err(String::from)?;
            let doc_id = doc["uuid"].as_str().unwrap_or("").to_string();
            let tag = format!("({}).md", &s.session[6..14.min(s.session.len())]);
            let mut stale: Vec<(String, String)> = api.docs(&project).await.unwrap_or_default().iter()
                .filter(|d| d["uuid"] != doc_id.as_str() && d["file_name"].as_str().is_some_and(|f| f.starts_with("Handoff - ") && f.ends_with(&tag)))
                .filter_map(|d| Some((project.clone(), d["uuid"].as_str()?.to_string()))).collect();
            let prev = &state["handoff"][&s.session];
            if let (Some(pd), Some(pp)) = (prev["doc"].as_str(), prev["project"].as_str()) { if pd != doc_id && !stale.iter().any(|(_, d)| d == pd) { stale.push((pp.into(), pd.into())); } }
            for (pid, id) in stale { let _ = api.delete_doc(&pid, &id).await; }
            state["handoff"][&s.session] = json!({"project": project, "doc": doc_id, "size": s.size, "at": now_iso()});
            save_state(&state)?;
            let vi = looks_vietnamese(&turns);
            let starter = if vi { format!("Đọc file \"{name}\" trong knowledge của project này (phần mình đã làm tiếp bên Claude Code), rồi làm tiếp từ bước tiếp theo ghi trong đó.") }
                else { format!("Read \"{name}\" in this project's knowledge (what I did in Claude Code after this project's chat), then carry on from the next step it names.") };
            let project_name = projects.iter().find(|p| p["uuid"] == project.as_str()).and_then(|p| p["name"].as_str()).unwrap_or(it.target.name()).to_string();
            Ok(Some(HandoffResult { title: s.title.clone(), project_name, starter }))
        };
        match step.await {
            Ok(Some(r)) => report.results.push(r),
            Ok(None) => {}
            Err(e) => report.errors.push(format!("{}: {e}", s.title)),
        }
        report.errors.append(&mut notes);
    }

    {
        let done: Vec<String> = state["toOfficial"]["skills"].as_array().cloned().unwrap_or_default().iter().filter_map(|v| v.as_str().map(String::from)).collect();
        for (name, dir) in gateway_user_skills(&store).into_iter().filter(|s| !done.contains(&s.0)) {
            match zip_skill(&dir, &name) {
                Ok(zip) => match api.upload_skill(&name, zip, false).await {
                    Ok(r) => { state["toOfficial"]["skills"].as_array_mut().unwrap().push(json!(name)); if r == "added" { report.skills_added += 1; } else { report.errors.push(format!("Skill \"{name}\" đã có trên tài khoản, giữ nguyên.")); } }
                    Err(e) => report.errors.push(format!("Skill {name}: {}", e.message)),
                },
                Err(e) => report.errors.push(format!("Skill {name}: {e}")),
            }
        }
    }
    if !report.results.is_empty() || report.skills_added > 0 { state["lastHandoff"] = json!(now_iso()); }
    save_state(&state)?;
    Ok(report)
}

