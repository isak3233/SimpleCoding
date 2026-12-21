//! The desktop supplies display paths. Only its project UUID crosses back.
use super::*;
use sc_core::protocol::{ComputerInfo, ComputerWorkflow, NewComputerChat};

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

pub fn agent(w: &Phone, hosts: &[ComputerInfo], index: i32) -> Result<()> {
    w.set_new_agent(index);
    if !w.get_host_id().is_empty() {
        let h = host(w, hosts)?;
        let mut labels = vec![SharedString::from("Default model")];
        if let Some(p) = h
            .capabilities
            .providers
            .iter()
            .filter(|p| p.installed)
            .nth(index as usize)
        {
            labels.extend(p.models.iter().map(|s| SharedString::from(s.as_str())));
        }
        labels.push("Custom model…".into());
        w.set_models(ModelRc::from(labels.as_slice()));
        w.set_model_index(0);
        w.set_new_model("".into());
    }
    Ok(())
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
    let i = w.get_model_index() as usize;
    let model = if i == 0 {
        None
    } else if i == p.models.len() + 1 {
        let custom = w.get_new_model();
        anyhow::ensure!(!custom.trim().is_empty(), "Enter a model ID");
        Some(custom.to_string())
    } else {
        Some(p.models.get(i - 1).context("Model unavailable")?.clone())
    };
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
