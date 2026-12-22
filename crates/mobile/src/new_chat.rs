//! The desktop supplies display paths. Only its project UUID crosses back.
use super::*;
use sc_core::models::{self, Catalog};
use sc_core::protocol::{ComputerInfo, ComputerWorkflow, NewComputerChat, WorkflowSummary};

pub fn destinations(w: &Phone, hosts: &[ComputerInfo]) {
    let rows = hosts
        .iter()
        .map(|h| Destination {
            id: h.computer_id.to_string().into(),
            title: computers::heading(h).into(),
            online: h.online,
        })
        .collect::<Vec<_>>();
    w.set_destinations(ModelRc::from(rows.as_slice()));
}

fn host<'a>(w: &Phone, hosts: &'a [ComputerInfo]) -> Result<&'a ComputerInfo> {
    let id = Uuid::parse_str(&w.get_host_id())?;
    hosts
        .iter()
        .find(|h| h.online && h.computer_id == id)
        .context("Computer offline")
}

pub fn projects(w: &Phone, hosts: &[ComputerInfo], query: &str) -> Result<()> {
    let h = host(w, hosts)?;
    let q = query.to_lowercase();
    let list = &h.capabilities.projects;
    let rows = list
        .iter()
        .filter(|p| p.name.to_lowercase().contains(&q) || p.path.to_lowercase().contains(&q))
        .map(|p| LocalProject {
            id: p.project_id.to_string().into(),
            name: p.name.clone().into(),
            path: p.path.clone().into(),
        })
        .collect::<Vec<_>>();
    w.set_host_name(h.name.clone().into());
    w.set_searchable(list.len() > 5);
    w.set_projects(ModelRc::from(rows.as_slice()));
    Ok(())
}

fn workflows(h: &ComputerInfo, id: Uuid) -> Result<Vec<&ComputerWorkflow>> {
    let p = h
        .capabilities
        .projects
        .iter()
        .find(|p| p.project_id == id)
        .context("Project unavailable")?;
    Ok(h.capabilities
        .workflows
        .iter()
        .filter(|g| !p.workflows.iter().any(|local| local.id == g.id))
        .chain(&p.workflows)
        .collect())
}

pub fn select(w: &Phone, hosts: &[ComputerInfo], id: SharedString) -> Result<()> {
    let h = host(w, hosts)?;
    let project_id = Uuid::parse_str(&id)?;
    let p = h
        .capabilities
        .projects
        .iter()
        .find(|p| p.project_id == project_id)
        .context("Project unavailable")?;
    w.set_project_id(id);
    w.set_selected_folder_name(p.name.clone().into());
    w.set_selected_folder(p.path.clone().into());
    w.set_allow_full(h.capabilities.allow_yolo);
    w.set_new_full(false);
    let agents = h
        .capabilities
        .providers
        .iter()
        .filter(|p| p.installed)
        .map(|p| SharedString::from(p.provider.label()))
        .collect::<Vec<_>>();
    w.set_agents(ModelRc::from(agents.as_slice()));
    let flows = workflows(h, project_id)?;
    let mut labels = vec![SharedString::from("No workflow")];
    labels.extend(flows.iter().map(|f| SharedString::from(f.name.as_str())));
    w.set_workflows(ModelRc::from(labels.as_slice()));
    w.set_workflow_index(
        flows
            .iter()
            .position(|f| f.id == "leader")
            .map_or(0, |i| i as i32 + 1),
    );
    agent(w, hosts, 0)?;
    w.set_page(6);
    Ok(())
}

fn show_models<'a>(w: &Phone, names: impl Iterator<Item = &'a str>, selected: usize) {
    let labels: Vec<_> = std::iter::once("Default model")
        .chain(names)
        .chain(["Custom model…"])
        .map(SharedString::from)
        .collect();
    w.set_models(ModelRc::from(labels.as_slice()));
    w.set_model_index(selected as i32);
}

pub fn agent(w: &Phone, hosts: &[ComputerInfo], index: i32) -> Result<()> {
    let h = host(w, hosts)?;
    w.set_new_agent(index);
    w.set_new_model("".into());
    let Some(p) = h
        .capabilities
        .providers
        .iter()
        .filter(|p| p.installed)
        .nth(index as usize)
    else {
        show_models(w, std::iter::empty(), 0);
        return Ok(());
    };
    // Older desktops (or relays) supply only IDs. Keep their order and choices.
    let known = models::defaults(p.provider);
    let names = p.models.iter().enumerate().map(|(i, id)| {
        p.model_names
            .get(i)
            .filter(|name| !name.is_empty())
            .or_else(|| {
                known
                    .iter()
                    .find(|(key, _)| key == id)
                    .map(|(_, name)| name)
            })
            .unwrap_or(id)
            .as_str()
    });
    show_models(w, names, 0);
    Ok(())
}

pub fn vm_workflows(w: &Phone, list: &[WorkflowSummary], preserve: bool) {
    let current = preserve.then(|| w.get_workflow_index());
    let mut labels = vec![SharedString::from("No workflow")];
    labels.extend(list.iter().map(|f| SharedString::from(f.name.as_str())));
    w.set_workflows(ModelRc::from(labels.as_slice()));
    let next_index = match current {
        Some(idx) if idx >= 0 && (idx as usize) < labels.len() => idx,
        _ => list
            .iter()
            .position(|f| f.id == "leader")
            .map_or(0, |i| i as i32 + 1),
    };
    w.set_workflow_index(next_index);
}

pub fn vm_selected_workflow(list: &[WorkflowSummary], index: i32) -> Option<String> {
    if index <= 0 {
        None
    } else {
        list.get(index as usize - 1).map(|w| w.id.clone())
    }
}

pub fn vm_agent(w: &Phone, catalog: &Catalog, index: i32) {
    w.set_new_agent(index);
    w.set_new_model("".into());
    let list = catalog.get(Provider::ALL[index as usize]);
    show_models(w, list.iter().map(|(_, name)| name.as_str()), 0);
}

pub fn refresh_vm(w: &Phone, old: &Catalog, new: &Catalog) {
    let provider = Provider::ALL[w.get_new_agent() as usize];
    let prev = old.get(provider);
    let next = new.get(provider);
    if prev == next {
        return;
    }
    let i = w.get_model_index() as usize;
    let selected = if i == 0 {
        0
    } else if let Some((id, _)) = prev.get(i - 1) {
        let index = models::index(next, id);
        if index > next.len() {
            w.set_new_model(id.as_str().into());
        }
        index
    } else {
        // Keep Custom selected even when its text is still empty.
        next.len() + 1
    };
    show_models(w, next.iter().map(|(_, name)| name.as_str()), selected);
}

fn selected_model<'a>(
    w: &Phone,
    mut ids: impl ExactSizeIterator<Item = &'a String>,
) -> Result<Option<String>> {
    let i = w.get_model_index() as usize;
    if i == 0 {
        Ok(None)
    } else if i == ids.len() + 1 {
        let custom = w.get_new_model();
        anyhow::ensure!(!custom.trim().is_empty(), "Enter a model ID");
        Ok(Some(custom.to_string()))
    } else {
        Ok(Some(ids.nth(i - 1).context("Model unavailable")?.clone()))
    }
}

pub fn vm_model(w: &Phone, catalog: &Catalog) -> Result<Option<String>> {
    let list = catalog.get(Provider::ALL[w.get_new_agent() as usize]);
    selected_model(w, list.iter().map(|(id, _)| id))
}

pub fn request(w: &Phone, hosts: &[ComputerInfo]) -> Result<ClientMsg> {
    let h = host(w, hosts)?;
    let project_id = Uuid::parse_str(&w.get_project_id())?;
    let p = h
        .capabilities
        .providers
        .iter()
        .filter(|p| p.installed)
        .nth(w.get_new_agent() as usize)
        .context("Agent unavailable")?;
    let model = selected_model(w, p.models.iter())?;
    let workflow = if w.get_workflow_index() > 0 {
        Some(
            workflows(h, project_id)?
                .get(w.get_workflow_index() as usize - 1)
                .context("Workflow unavailable")?
                .id
                .clone(),
        )
    } else {
        None
    };
    Ok(ClientMsg::ComputerNewChat {
        computer_id: h.computer_id,
        chat: NewComputerChat {
            project_id,
            provider: p.provider,
            model,
            workflow,
            effort: None,
            yolo: w.get_allow_full() && w.get_new_full(),
            text: w.get_new_prompt().trim().into(),
        },
    })
}

#[cfg(all(test, not(target_os = "android")))]
#[test]
fn phone_model_selection() -> Result<()> {
    use sc_core::protocol::{ComputerCapabilities, ComputerProject, ComputerProvider};

    slint::platform::set_platform(Box::new(crate::screenshot::Headless))?;
    let w = Phone::new()?;
    let fallback = Catalog::default();
    vm_agent(&w, &fallback, 0);
    assert_eq!(vm_model(&w, &fallback)?, None);
    assert_eq!(w.get_models().row_data(8).unwrap(), "Opus 5.5");
    w.set_model_index(8);
    assert_eq!(vm_model(&w, &fallback)?.as_deref(), Some("claude-opus-5-5"));

    vm_agent(&w, &fallback, 1);
    assert_eq!(w.get_model_index(), 0);
    let vm = Catalog {
        codex: vec![("gpt-6.2-sol".into(), "GPT-6.2 Sol".into())],
        ..Default::default()
    };
    w.set_model_index(3);
    refresh_vm(&w, &fallback, &vm);
    assert_eq!(w.get_model_index(), 1);
    assert_eq!(vm_model(&w, &vm)?.as_deref(), Some("gpt-6.2-sol"));

    // A selected fallback missing from the VM list becomes a custom ID.
    vm_agent(&w, &fallback, 1);
    w.set_model_index(1);
    refresh_vm(&w, &fallback, &vm);
    assert_eq!(w.get_model_index(), 2);
    assert_eq!(vm_model(&w, &vm)?.as_deref(), Some("gpt-6.3-astra"));
    w.set_new_model("".into());
    assert!(vm_model(&w, &vm).is_err());
    w.set_new_model("private-model".into());
    refresh_vm(&w, &vm, &fallback);
    assert_eq!(vm_model(&w, &fallback)?.as_deref(), Some("private-model"));
    vm_agent(&w, &fallback, 0);
    assert!(w.get_new_model().is_empty());

    let id = Uuid::new_v4();
    let hosts = [ComputerInfo {
        computer_id: id,
        name: "Desktop".into(),
        online: true,
        last_seen: 0,
        capabilities: ComputerCapabilities {
            projects: vec![ComputerProject {
                project_id: id,
                name: "Demo".into(),
                path: "/demo".into(),
                workflows: vec![],
            }],
            providers: vec![ComputerProvider {
                provider: Provider::Claude,
                installed: true,
                models: vec!["special".into(), "sonnet".into()],
                model_names: vec!["Desktop model".into()],
            }],
            ..Default::default()
        },
    }];
    w.set_host_id(id.to_string().into());
    select(&w, &hosts, id.to_string().into())?;
    assert_eq!(w.get_models().row_data(1).unwrap(), "Desktop model");
    assert_eq!(w.get_models().row_data(2).unwrap(), "Sonnet (latest)");
    w.set_new_model("custom".into());
    for (i, expected) in [None, Some("special"), Some("sonnet"), Some("custom")]
        .into_iter()
        .enumerate()
    {
        w.set_model_index(i as i32);
        let ClientMsg::ComputerNewChat { chat, .. } = request(&w, &hosts)? else {
            panic!()
        };
        assert_eq!(chat.model.as_deref(), expected);
    }
    Ok(())
}
