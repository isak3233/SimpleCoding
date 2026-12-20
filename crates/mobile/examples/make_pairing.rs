use anyhow::{Result, bail};
use sc_core::pairing::Pairing;
use std::{env, fs};

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [
        host,
        ssh_port,
        user,
        daemon_port,
        token,
        key,
        host_key,
        name,
    ] = args.as_slice()
    else {
        bail!(
            "usage: make_pairing HOST SSH_PORT USER DAEMON_PORT TOKEN PRIVATE_KEY HOST_KEY_PUB NAME"
        );
    };
    let pairing = Pairing {
        v: 2,
        host: host.clone(),
        ssh_port: ssh_port.parse()?,
        user: user.clone(),
        daemon_port: daemon_port.parse()?,
        sync_port: 7878,
        token: token.clone(),
        key: fs::read_to_string(key)?,
        host_key: fs::read_to_string(host_key)?.trim().to_owned(),
        name: name.clone(),
    };
    println!("{}", pairing.encode()?);
    Ok(())
}
