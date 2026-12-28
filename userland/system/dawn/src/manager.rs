use std::collections::BTreeMap;

use futures_util::stream::{
    FuturesUnordered,
    StreamExt,
};

use petgraph::{
    Direction::Incoming,
    algo::toposort,
    graph::{
        DiGraph,
        NodeIndex,
    },
};

use vasync::{
    Handle,
    race,
};

use vespertine_abi::{
    ProcState,
    Signal,
};

use vstd::{
    Error, StdResult, Write, exec::Namespace, log::SystemLog, ready,
};

use crate::boot::{
    self, BootCaps, PROVIDERS, Provider, READY_TIMEOUT_NS, Running,
};

fn graph(providers: &[Provider]) -> StdResult<DiGraph<&Provider, ()>> {
    let mut graph = DiGraph::new();
    let mut ids = BTreeMap::new();

    for provider in providers {
        let node = graph.add_node(provider);
        if ids.insert(provider.name, node).is_some() {
            return Err(Error::invalid_argument(format!("duplicate provider '{}'", provider.name)));
        }
    }

    for provider in providers {
        for &name in provider.requires {
            let &dependency = ids.get(name)
                .ok_or_else(|| Error::invalid_argument(format!("'{}' requires unknown provider '{}'", provider.name, name)))?;
            graph.update_edge(dependency, ids[provider.name], ());
        }
    }

    toposort(&graph, None).map_err(|cycle| {
        Error::invalid_argument(format!("dependency cycle at '{}'", graph[cycle.node_id()].name))?;
    });

    Ok(graph)
}

pub struct Pending(Option<Running>);

impl Pending {
    pub fn commit(mut self) -> Running {
        self.0.take().unwrap()
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(child) = self.0.take() {
            if let Err(error) = child.process.terminate() {
                eprintln!("dawn: terminating {}: {error:?}", child.name);
            }
        }
    }
}

pub async fn start(handle: &Handle, caps: &BootCaps, view: &Namespace, provider: &Provider) -> StdResult<Pending> {
    let (process, event) = boot::begin(caps, view, provider)?;
    let id = process.handle();
    let pending = Pending(Some(Running { name: provider.name.into(), process }));
    
    let exited = async {
        handle.ready(id, Signal::TERMINATED).await?;
        Err(Error::application(format!("{} exited before ready", provider.name)))
    };

    let timeout = async {
        handle.sleep(READY_TIMEOUT_NS as u64).await?;
        Err(Error::application(format!("{} readiness timed out", provider.name)))
    };

    let ready = handle.ready(event.id(), ready::SIGNAL);
    race(exited, race(ready, timeout)).await?;

    let info = pending.0.as_ref().unwrap().process.info()?;
    if info.state != ProcState::Running {
        return Err(Error::application(format!("{} stopped at readiness", provider.name)));
    }

    Ok(pending)
}

pub async fn bootstrap(handle: &Handle, caps: &BootCaps, view: &Namespace) -> StdResult<Vec<Running>> {
    let graph = graph(PROVIDERS)?;
    let mut remaining: Vec<_> = graph.node_indices()
        .map(|node| graph.neighbors_directed(node, Incoming).count()).collect();

    let launch = |node: NodeIndex| {
        let provider = graph[node];
        async move {
            let result = start(handle, caps, view, provider).await;
            (node, result)
        }
    };

    let mut starts = FuturesUnordered::new();

    for node in graph.node_indices() {
        if remaining[node.index()] == 0 {
            starts.push(launch(node));
        }
    }

    let mut running = Vec::new();

    while let Some((node, result)) = starts.next().await {
        let child = result?;
        println!("[INFO] [dawn] {} ready", graph[node].name);
        running.push(child);
        for dependent in graph.neighbors(node) {
            let count = &mut remaining[dependent.index()];
            *count -= 1;
            if *count == 0 { starts.push(launch(dependent)) };
        }
    }

    Ok(running.into_iter().map(Pending::commit).collect())
}

pub async fn supervise(handle: &Handle, running: Vec<Running>, log: &SystemLog) -> StdResult<()> {
    let mut exits = FuturesUnordered::new();
    for child in running {
        exits.push(async move {
            handle.ready(child.process.handle(), Signal::TERMINATED).await?;
            Ok::<_, Error>(child)
        });
    }

    while let Some(result) = exits.next().await {
        let child = result?;

        let status = match child.process.info() {
            Ok(info) => format!("{} (status {})", info.short_status(), info.status_code()),
            Err(e) => format!("{error:?}")
        };

        let message = format!("dawn: '{}' terminated {status}", child.name);
        println!("[WARN] {message}");
        let _ = log.warn(&message);
    }
}
