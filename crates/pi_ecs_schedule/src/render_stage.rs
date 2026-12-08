//! Schedule adapter for an application-owned render graph and its runner.
#[path = "render_stage_inner.rs"]
mod render_stage_inner;

use crate::{
    executor::ExecutorId,
    stage::{Stage, StageId},
};
use pi_ecs_core::world::WorldRef;
use pi_ecs_types::error::EcsError;

/// # 用途
/// 将应用的渲染图放进 Schedule。图负责资源顺序与 GPU 同步；runner 返回前须归还 World 访问。
pub struct RenderStage<G, R> {
    /// # 用途
    /// 阶段在 Schedule 中的身份。
    id: StageId,
    /// # 用途
    /// 跨帧持有应用构造的渲染图。
    graph: G,
    /// # 用途
    /// 定义一次渲染图执行。
    run_graph: R,
}

impl<G, R> RenderStage<G, R>
where
    R: FnMut(&mut G, WorldRef<'_>) -> Result<(), EcsError>,
{
    /// # 用途
    /// 绑定渲染图及其执行入口。构造时不访问 World。
    pub fn new(id: StageId, graph: G, run_graph: R) -> Self {
        Self {
            id,
            graph,
            run_graph,
        }
    }

    /// # 用途
    /// 只读查看渲染图。
    pub fn graph(&self) -> &G {
        &self.graph
    }
}

impl<G: 'static, R: 'static> Stage for RenderStage<G, R>
where
    R: FnMut(&mut G, WorldRef<'_>) -> Result<(), EcsError>,
{
    /// # 用途
    /// 渲染图由应用配置，本适配器无额外配置校验。
    fn validate_configuration(&self) -> Result<(), EcsError> {
        Ok(())
    }
    /// # 用途
    /// 渲染阶段安装不需要额外的执行器校验。
    fn validate_install(&self) -> Result<(), EcsError> {
        Ok(())
    }
    /// # 用途
    /// 把本次 World 访问交给应用 runner 执行渲染图，并返回执行结果。
    fn run(&mut self, cx: &mut crate::stage::StageRun<'_>) -> Result<(), EcsError> {
        self.run_inner(cx)
    }
    /// # 用途
    /// runner 已归还 World 访问，卸载阶段时无需另行清偿。
    fn release_world(&mut self, _: &mut crate::stage::StageTeardown<'_>) -> Result<(), EcsError> {
        Ok(())
    }
}

impl<G: 'static, R: 'static> crate::stage::StageRegistration for RenderStage<G, R>
where
    R: FnMut(&mut G, WorldRef<'_>) -> Result<(), EcsError>,
{
    /// # 用途
    /// 返回渲染阶段身份；不要求 Schedule 提供执行器。
    fn registration(&self) -> (StageId, Option<ExecutorId>) {
        (self.id, None)
    }
}
