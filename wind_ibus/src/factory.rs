//! `org.freedesktop.IBus.Factory`：IBus daemon 调 `CreateEngine` 时构造引擎实例。
//!
//! 不用 librush 的 `Factory`（它内部的 `Engine::new` 把路径写死为 `/Engine/1`，
//! 多实例时后续注册静默失败），自己实现 D-Bus 接口：递增 id → 注册到
//! `/Engine/N` → 返回路径。

use std::sync::atomic::{AtomicU32, Ordering};

use tracing::info;
use zbus::{Connection, fdo, interface, zvariant::ObjectPath};

use crate::engine_iface::EngineIface;

/// 下一个引擎实例的 id（从 1 开始，与 IBus 的 `ibus_factory_real_create_engine` 惯例一致）。
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// 我们的引擎工厂：持有总线连接，用于注册引擎对象到递增路径。
pub struct WindFactory {
    conn: Connection,
}

impl WindFactory {
    pub fn new(conn: Connection) -> Self {
        Self { conn }
    }

    /// 注册工厂到 IBus 的标准工厂路径。
    pub async fn register(self) -> Result<(), zbus::Error> {
        let conn = self.conn.clone();
        conn.object_server()
            .at("/org/freedesktop/IBus/Factory", self)
            .await?;
        Ok(())
    }
}

#[interface(name = "org.freedesktop.IBus.Factory")]
impl WindFactory {
    #[zbus(name = "CreateEngine")]
    async fn create_engine(&mut self, name: String) -> fdo::Result<ObjectPath<'static>> {
        // component XML 里只声明了一个引擎；名字对不上也不拒绝——拒绝会让
        // IBus 侧表现为「输入法装好了但选不出来」，比多打一条日志难查得多。
        if name != crate::ibus_frontend::ENGINE_NAME {
            info!("CreateEngine 收到非预期引擎名 {name:?}，仍按 windinput 处理");
        }
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = format!("/org/freedesktop/IBus/Engine/{id}");
        let engine = EngineIface::new(id);
        self.conn
            .object_server()
            .at(path.clone(), engine)
            .await
            .map_err(|e| fdo::Error::Failed(e.to_string()))?;
        info!("创建 engine #{id} 于 {path}");
        // ObjectPath::from_string_unchecked：路径由递增 id 拼接，必定合法。
        Ok(ObjectPath::from_string_unchecked(path))
    }
}
