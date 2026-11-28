//! Short-lived PipeWire connections: registry snapshots and stream volumes (channelVolumes of the Props param).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Cursor;
use std::rc::Rc;

use anyhow::{Context, Result, anyhow, bail};
use pipewire as pw;
use pw::spa::param::ParamType;
use pw::spa::pod::deserialize::PodDeserializer;
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::{Object, Pod, Property, PropertyFlags, Value, ValueArray};
use pw::spa::sys::{SPA_PARAM_Props, SPA_PROP_channelVolumes, SPA_TYPE_OBJECT_Props};
use pw::spa::utils::dict::DictRef;
use pw::types::ObjectType;

/// A registry global with its properties copied out.
#[derive(Clone, Debug)]
pub(crate) struct Global {
    pub id: u32,
    pub kind: ObjectType,
    pub props: HashMap<String, String>,
}

impl Global {
    pub fn new(global: &pw::registry::GlobalObject<&DictRef>) -> Global {
        Global {
            id: global.id,
            kind: global.type_.clone(),
            props: global
                .props
                .map(|p| {
                    p.iter()
                        .map(|(k, v)| (k.to_owned(), v.to_owned()))
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    pub fn prop(&self, key: &str) -> Option<&str> {
        self.props.get(key).map(String::as_str)
    }

    pub fn is_node(&self) -> bool {
        self.kind == ObjectType::Node
    }
}

pub(crate) struct Session {
    pub mainloop: pw::main_loop::MainLoopRc,
    _context: pw::context::ContextRc,
    pub core: pw::core::CoreRc,
    pub registry: pw::registry::RegistryRc,
}

impl Session {
    pub fn connect() -> Result<Session> {
        pw::init();
        let mainloop = pw::main_loop::MainLoopRc::new(None).context("PipeWire main loop")?;
        let context = pw::context::ContextRc::new(&mainloop, None).context("PipeWire context")?;
        let core = context
            .connect_rc(None)
            .context("connecting to PipeWire (is it running?)")?;
        let registry = core.get_registry_rc().context("PipeWire registry")?;
        Ok(Session {
            mainloop,
            _context: context,
            core,
            registry,
        })
    }

    /// Runs the loop until the server has handled every request sent so far (and sent their events).
    pub fn roundtrip(&self) -> Result<()> {
        let done = Rc::new(Cell::new(false));
        let failed = Rc::new(RefCell::new(None));
        let pending = self.core.sync(0).context("PipeWire sync")?;
        let (d, f) = (done.clone(), failed.clone());
        let (l1, l2) = (self.mainloop.clone(), self.mainloop.clone());
        let _listener = self
            .core
            .add_listener_local()
            .done(move |id, seq| {
                if id == pw::core::PW_ID_CORE && seq == pending {
                    d.set(true);
                    l1.quit();
                }
            })
            .error(move |id, _, _, message| {
                if id == pw::core::PW_ID_CORE {
                    *f.borrow_mut() = Some(message.to_owned());
                    l2.quit();
                }
            })
            .register();
        while !done.get() {
            if let Some(e) = failed.borrow_mut().take() {
                bail!("PipeWire: {e}");
            }
            self.mainloop.run();
        }
        Ok(())
    }

    pub fn globals(&self) -> Result<Vec<Global>> {
        let found = Rc::new(RefCell::new(Vec::new()));
        let f = found.clone();
        let _listener = self
            .registry
            .add_listener_local()
            .global(move |g| f.borrow_mut().push(Global::new(g)))
            .register();
        self.roundtrip()?;
        Ok(found.take())
    }

    fn bind_node(&self, node: &Global) -> Result<pw::node::Node> {
        let global = pw::registry::GlobalObject {
            id: node.id,
            permissions: pw::permissions::PermissionFlags::empty(),
            type_: ObjectType::Node,
            version: 0,
            props: None::<&DictRef>,
        };
        self.registry
            .bind(&global)
            .with_context(|| format!("binding PipeWire node {}", node.id))
    }

    /// The node's channel volumes (linear), None if it has none (or is gone).
    pub fn volumes(&self, node: &Global) -> Result<Option<Vec<f32>>> {
        let proxy = self.bind_node(node)?;
        let found = Rc::new(RefCell::new(None));
        let f = found.clone();
        let _listener = proxy
            .add_listener_local()
            .param(move |_, _, _, _, pod| {
                if let Some(pod) = pod
                    && f.borrow().is_none()
                {
                    *f.borrow_mut() = channel_volumes(pod.as_bytes());
                }
            })
            .register();
        proxy.enum_params(0, Some(ParamType::Props), 0, u32::MAX);
        self.roundtrip()?;
        Ok(found.take())
    }

    pub fn set_volumes(&self, node: &Global, volumes: &[f32]) -> Result<()> {
        let proxy = self.bind_node(node)?;
        let bytes = volumes_pod(volumes)?;
        let pod = Pod::from_bytes(&bytes).ok_or_else(|| anyhow!("bad Props pod"))?;
        proxy.set_param(ParamType::Props, 0, pod);
        self.roundtrip()
    }
}

/// channelVolumes out of a Props object pod.
pub(crate) fn channel_volumes(pod: &[u8]) -> Option<Vec<f32>> {
    let Ok((_, Value::Object(object))) = PodDeserializer::deserialize_any_from(pod) else {
        return None;
    };
    object.properties.into_iter().find_map(|p| match p.value {
        Value::ValueArray(ValueArray::Float(v)) if p.key == SPA_PROP_channelVolumes => Some(v),
        _ => None,
    })
}

/// A Props object pod that sets only channelVolumes.
pub(crate) fn volumes_pod(volumes: &[f32]) -> Result<Vec<u8>> {
    let value = Value::Object(Object {
        type_: SPA_TYPE_OBJECT_Props,
        id: SPA_PARAM_Props,
        properties: vec![Property {
            key: SPA_PROP_channelVolumes,
            flags: PropertyFlags::empty(),
            value: Value::ValueArray(ValueArray::Float(volumes.to_vec())),
        }],
    });
    let (out, _) = PodSerializer::serialize(Cursor::new(Vec::new()), &value)
        .map_err(|e| anyhow!("serializing Props: {e:?}"))?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_volumes_round_trip() {
        let pod = volumes_pod(&[0.25, 0.5]).expect("pod");
        assert_eq!(channel_volumes(&pod), Some(vec![0.25, 0.5]));
        // A Props object without channelVolumes, and garbage, give None.
        let other = Value::Object(Object {
            type_: SPA_TYPE_OBJECT_Props,
            id: SPA_PARAM_Props,
            properties: vec![Property {
                key: pw::spa::sys::SPA_PROP_mute,
                flags: PropertyFlags::empty(),
                value: Value::Bool(true),
            }],
        });
        let (out, _) =
            PodSerializer::serialize(Cursor::new(Vec::new()), &other).expect("serialize");
        assert_eq!(channel_volumes(&out.into_inner()), None);
        assert_eq!(channel_volumes(&[1, 2, 3]), None);
    }
}
