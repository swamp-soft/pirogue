use super::{Client, Entry, Lane, Signal, Store, cores, hex, key, parse_color};
use crate::files::invalid;
use serde_json::json;
// What Pirogue told this tab about its lane. A browser has no environment to hold it.
#[cfg(target_arch = "wasm32")]
use crate::shell::context;
#[cfg(not(target_arch = "wasm32"))]
use std::env::var as context;
use std::{
    collections::HashSet,
    ffi::OsString,
    io::{self, Write},
    path::Path,
};

const HELP: &str = "piro lane   saved workspaces and agent activity

  piro lane list [--json] [--workspace NAME]
  piro lane status [KEY] [--json]       Omit KEY inside a running lane
  piro lane add KEY [options]           Save a definition without starting it
  piro lane edit KEY [options]          Update a saved definition
  piro lane remove KEY --confirm KEY    Forget a closed lane, keep its files
  piro lane notify running|waiting|done|failed [--progress 0..100]
  piro lane guide                       Print a short handoff prompt

  --workspace NAME   --title NAME   --color RRGGBB   --cwd PATH
  --client piro|codex|claude|agy|system   --session UUID
  --cores N   --memory-mib N   --gpu-pct N   --vram-mib N

Use none to clear a budget, color or session. Limits are advisory.
Open the board with pirogue --lanes. Review one lane with pirogue --lane KEY.
No automatic session selection. Reports omit folders and session IDs.";

pub const GUIDE:&str="I am moving interactive work to Pirogue, a terminal with named, colored lanes, split panes and a Hogwatch resource view. Keep existing jobs running.
At the next safe checkpoint, give me the client name, working folder, exact resume ID or a way to select this conversation, current objective, verified progress, live workers and next action. Omit secrets. If the ID is unknown, say so. Do not guess, pick the latest session, start another worker or close this terminal.
I will open the lane in Pirogue. Once resumed, verify the folder, branch, checkpoint and existing workers before continuing. Inside a Pirogue lane use piro lane status --json and piro lane notify running --progress 25 as appropriate. Report waiting when you need me, done when verified, or failed on a blocker. These signals are advisory. Use Hogwatch for shared capacity and queue coordination.";

fn current() -> io::Result<String> {
    context("PIROGUE_LANE")
        .map_err(|_| invalid("Specify a lane key or run inside a saved Pirogue lane"))
        .and_then(|s| key(&s))
}

fn lookup(store: &Store, id: &str) -> io::Result<Entry> {
    let id = key(id)?;
    store
        .list()?
        .into_iter()
        .find(|e| e.lane.key == id)
        .ok_or_else(|| invalid("Lane not found. Try piro lane list."))
}

fn report(entries: &[Entry], json: bool, out: &mut impl Write) -> io::Result<()> {
    if json {
        let rows=entries.iter().map(|e|{
            let l=&e.lane;
            let s=&e.status;
            json!({"key":l.key,"workspace":l.workspace,"title":l.title,"client":l.client,"color":l.color.map(hex),
                "resume":l.session.is_some(),"budget":l.budget,"state":s.phase,"started_ms":s.started_ms,
                "ended_ms":s.ended_ms,"exit_code":s.code,"pulse":s.pulse})
        }).collect::<Vec<_>>();
        writeln!(out, "{}", json!({"schema":"pirogue.lanes.v1","lanes":rows}))
    } else {
        if entries.is_empty() {
            return writeln!(
                out,
                "No lanes. Save one with piro lane add KEY or open pirogue --lanes."
            );
        }
        writeln!(
            out,
            "{:<17} {:<9} {:<14} {:<9} WORKSPACE / TITLE",
            "KEY", "CLIENT", "STATE", "COLOR"
        )?;
        for e in entries {
            let l = &e.lane;
            writeln!(
                out,
                "{:<17} {:<9} {:<14} {:<9} {} / {}{}",
                l.key,
                l.client.id(),
                e.status.label(),
                l.color.map(hex).unwrap_or_else(|| "—".into()),
                l.workspace,
                l.title,
                e.status
                    .pulse
                    .and_then(|p| p.progress)
                    .map(|n| format!("  {n}%"))
                    .unwrap_or_default()
            )?;
        }
        Ok(())
    }
}

fn options(lane: &mut Lane, args: &[&str]) -> io::Result<()> {
    let mut seen = HashSet::new();
    let (pairs, tail) = args.as_chunks::<2>();
    if !tail.is_empty() {
        return Err(invalid("Each lane option needs a value"));
    }
    let number = |s: &str| {
        s.parse::<u32>()
            .map_err(|_| invalid("Use a positive integer or none"))
    };
    for pair in pairs {
        let (opt, v) = (pair[0], pair[1]);
        if !seen.insert(opt) {
            return Err(invalid("Duplicate lane option"));
        }
        let value = (v != "none").then_some(v);
        match opt {
            "--title" => lane.title = v.into(),
            "--workspace" => lane.workspace = v.into(),
            "--color" => lane.color = value.map(parse_color).transpose()?,
            "--client" => {
                lane.client = Client::ALL
                    .into_iter()
                    .find(|c| c.id() == v)
                    .ok_or_else(|| invalid("Choose piro, codex, claude, agy or system"))?
            }
            "--cwd" => {
                if v.is_empty() {
                    return Err(invalid("Provide a working folder"));
                }
                lane.cwd = std::path::absolute(Path::new(v))?;
            }
            "--session" => lane.session = value.map(String::from),
            "--cores" => lane.budget.millicores = value.map(cores).transpose()?,
            "--memory-mib" => lane.budget.memory_mib = value.map(number).transpose()?,
            "--gpu-pct" => lane.budget.gpu_pct = value.map(number).transpose()?,
            "--vram-mib" => lane.budget.vram_mib = value.map(number).transpose()?,
            _ => return Err(invalid("Unknown lane option. Try piro lane --help.")),
        }
    }
    lane.validate()
}

fn execute(args: &[&str], out: &mut impl Write) -> io::Result<()> {
    let usage = || invalid("Invalid lane arguments. Try piro lane --help.");
    match args {
        ["help" | "--help" | "-h"] => writeln!(out, "{HELP}"),
        ["guide"] => writeln!(out, "{GUIDE}"),
        ["notify", state, rest @ ..] => {
            let signal = match *state {
                "running" => Signal::Running,
                "waiting" => Signal::Waiting,
                "done" => Signal::Done,
                "failed" => Signal::Failed,
                _ => return Err(usage()),
            };
            let progress = match rest {
                [] => None,
                ["--progress", n] => Some(
                    n.parse::<u8>()
                        .ok()
                        .filter(|n| *n <= 100)
                        .ok_or_else(usage)?,
                ),
                _ => return Err(usage()),
            };
            let id = current()?;
            let run =
                context("PIROGUE_RUN").map_err(|_| invalid("Start this lane in Pirogue first"))?;
            Store::local()?.notify(&id, &run, signal, progress)?;
            writeln!(out, "{id}  {}", signal.label())
        }
        [action @ ("add" | "edit"), id, rest @ ..] => {
            let store = Store::local()?;
            let id = key(id)?;
            let old = if *action == "edit" {
                Some(lookup(&store, &id)?.lane)
            } else {
                None
            };
            let mut lane = match &old {
                Some(e) => e.clone(),
                None => Lane::new(id, crate::files::here()?),
            };
            options(&mut lane, rest)?;
            if let Some(old) = &old
                && old.client != lane.client
                && old.session.is_some()
                && !rest
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .any(|pair| pair[0] == "--session")
            {
                return Err(invalid(
                    "Changing clients requires --session none or a new ID",
                ));
            }
            store.save(old.as_ref(), &lane)?;
            writeln!(
                out,
                "Saved {}. Review with pirogue --lane {}",
                lane.key, lane.key
            )
        }
        ["remove", id, "--confirm", word] if id == word => {
            let store = Store::local()?;
            let e = lookup(&store, id)?;
            store.remove(&e.lane)?;
            writeln!(
                out,
                "Forgot {}. Files and client sessions were kept.",
                e.lane.key
            )
        }
        ["remove", ..] => Err(invalid(
            "To forget a closed lane, use piro lane remove KEY --confirm KEY",
        )),
        [] => report(&Store::local()?.list()?, false, out),
        [op @ ("list" | "status"), rest @ ..] => {
            let mut json = false;
            let mut filter = None;
            let mut iter = rest.iter().copied();
            while let Some(arg) = iter.next() {
                match arg {
                    "--json" if !json => json = true,
                    "--workspace" if *op == "list" && filter.is_none() => {
                        filter = Some(iter.next().ok_or_else(usage)?)
                    }
                    id if *op == "status" && filter.is_none() && !id.starts_with('-') => {
                        filter = Some(id)
                    }
                    _ => return Err(usage()),
                }
            }
            let store = Store::local()?;
            let rows = if *op == "status" {
                let id = match filter {
                    Some(v) => key(v)?,
                    None => current()?,
                };
                vec![lookup(&store, &id)?]
            } else {
                store
                    .list()?
                    .into_iter()
                    .filter(|e| {
                        filter.is_none_or(|name| e.lane.workspace.eq_ignore_ascii_case(name))
                    })
                    .collect()
            };
            report(&rows, json, out)
        }
        _ => Err(usage()),
    }
}

pub fn run(args: &[OsString], mut out: &mut dyn Write) -> io::Result<u8> {
    let args = args
        .iter()
        .map(|arg| {
            arg.to_str()
                .ok_or_else(|| invalid("Lane arguments must be UTF-8"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    execute(&args, &mut out)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reports_redact_conversation_and_location() {
        let lane = Lane {
            client: Client::Agy,
            session: Some("secret-agent-id".into()),
            ..Lane::new(
                "qa".into(),
                std::env::current_dir().unwrap().join("secret-folder"),
            )
        };
        let e = Entry {
            lane,
            status: Default::default(),
        };
        for json in [false, true] {
            let mut out = vec![];
            report(std::slice::from_ref(&e), json, &mut out).unwrap();
            assert!(!String::from_utf8(out).unwrap().contains("secret"));
        }
    }
}
