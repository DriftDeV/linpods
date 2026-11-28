// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! Is an app recording from the virtual mic? (WPods.Service MicDevice.cs watches Windows capture sessions; here a
//! registry listener counts the PipeWire links out of the node's ports.)

use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::mpsc;
use std::thread::JoinHandle;

use anyhow::{Context, Result, anyhow};
use pipewire as pw;

use crate::pw::{Global, Session};

/// The node's id and every link (id -> output node id) the registry announced.
#[derive(Default)]
struct Links {
    node_name: String,
    node: Option<u32>,
    links: HashMap<u32, u32>,
    capturing: bool,
}

impl Links {
    fn add(&mut self, global: &Global) {
        if global.is_node() && global.prop("node.name") == Some(&self.node_name) {
            self.node = Some(global.id);
        } else if global.kind == pw::types::ObjectType::Link
            && let Some(output) = global.prop("link.output.node").and_then(|n| n.parse().ok())
        {
            self.links.insert(global.id, output);
        }
    }

    fn remove(&mut self, id: u32) {
        if self.node == Some(id) {
            self.node = None;
        }
        self.links.remove(&id);
    }

    /// Some(new state) when it changed.
    fn change(&mut self) -> Option<bool> {
        let now = self
            .node
            .is_some_and(|node| self.links.values().any(|&output| output == node));
        (now != self.capturing).then(|| {
            self.capturing = now;
            now
        })
    }
}

/// Watches on its own thread; Drop stops it.
pub(crate) struct CaptureMonitor {
    quit: pw::channel::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl CaptureMonitor {
    pub fn start(node_name: &str, on: Box<dyn Fn(bool) + Send + Sync>) -> Result<CaptureMonitor> {
        let (ready, started) = mpsc::channel();
        let (quit, quit_rx) = pw::channel::channel();
        let node_name = node_name.to_owned();
        let thread = std::thread::Builder::new()
            .name("linpods-capture".into())
            .spawn(move || {
                let session = match Session::connect() {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                let links = Rc::new(RefCell::new(Links {
                    node_name,
                    ..Links::default()
                }));
                let notify = move |links: &mut Links| {
                    if let Some(capturing) = links.change() {
                        // A panic must not unwind into libpipewire.
                        let _ = catch_unwind(AssertUnwindSafe(|| on(capturing)));
                    }
                };
                let notify = Rc::new(notify);
                let (l1, n1, l2, n2) = (links.clone(), notify.clone(), links, notify);
                let _registry = session
                    .registry
                    .add_listener_local()
                    .global(move |g| {
                        let mut links = l1.borrow_mut();
                        links.add(&Global::new(g));
                        n1(&mut links);
                    })
                    .global_remove(move |id| {
                        let mut links = l2.borrow_mut();
                        links.remove(id);
                        n2(&mut links);
                    })
                    .register();
                let mainloop = session.mainloop.clone();
                let _core = session
                    .core
                    .add_listener_local()
                    .error(move |id, _, _, _| {
                        if id == pw::core::PW_ID_CORE {
                            mainloop.quit();
                        }
                    })
                    .register();
                let mainloop = session.mainloop.clone();
                let _quit = quit_rx.attach(session.mainloop.loop_(), move |()| mainloop.quit());
                let _ = ready.send(Ok(()));
                session.mainloop.run();
            })
            .context("starting the capture monitor thread")?;
        let monitor = CaptureMonitor {
            quit,
            thread: Some(thread),
        };
        started
            .recv()
            .map_err(|_| anyhow!("capture monitor thread died"))??;
        Ok(monitor)
    }
}

impl Drop for CaptureMonitor {
    fn drop(&mut self) {
        let _ = self.quit.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn global(id: u32, kind: pw::types::ObjectType, props: &[(&str, &str)]) -> Global {
        Global {
            id,
            kind,
            props: props
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        }
    }

    #[test]
    fn counts_links_out_of_the_node() {
        use pw::types::ObjectType::{Link, Node};
        let mut links = Links {
            node_name: "linpods-mic".into(),
            ..Links::default()
        };
        // A link seen before the node still counts once the node shows up.
        links.add(&global(50, Link, &[("link.output.node", "40")]));
        assert_eq!(links.change(), None);
        links.add(&global(40, Node, &[("node.name", "linpods-mic")]));
        assert_eq!(links.change(), Some(true));
        // Links into the node (none for a source) or between other nodes do not count.
        links.add(&global(
            51,
            Link,
            &[("link.output.node", "41"), ("link.input.node", "40")],
        ));
        links.add(&global(41, Node, &[("node.name", "other")]));
        links.add(&global(52, Link, &[("link.output.node", "40")]));
        assert_eq!(links.change(), None);
        links.remove(50);
        assert_eq!(links.change(), None, "a second link still records");
        links.remove(52);
        assert_eq!(links.change(), Some(false));
        links.add(&global(53, Link, &[("link.output.node", "40")]));
        assert_eq!(links.change(), Some(true));
        links.remove(40);
        assert_eq!(links.change(), Some(false), "node gone");
    }
}
