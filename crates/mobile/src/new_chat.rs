//! The desktop supplies display paths. Only its project UUID crosses back.
use super::*;
use sc_core::protocol::ComputerInfo;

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
