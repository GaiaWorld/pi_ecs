//! 通过本次阶段授权运行应用持有的渲染图。
use super::{EcsError, RenderStage, WorldRef};
use crate::stage::StageRun;

impl<G, R> RenderStage<G, R>
where
    R: FnMut(&mut G, WorldRef<'_>) -> Result<(), EcsError>,
{
    pub(super) fn run_inner(&mut self, cx: &mut StageRun<'_>) -> Result<(), EcsError> {
        let world = &mut *cx.world;
        (self.run_graph)(&mut self.graph, world)
    }
}
