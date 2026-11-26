//! 系统创建的配对芯；真实安装复用宿主的直接写与发布协议。
use super::*;

impl<B: SystemBundle<Shape = B> + 'static> InsertState<B> {
    pub(super) fn declaration_inner(&self) -> AccessDeclaration {
        let mut components = self.ordered_components.clone();
        components.sort_unstable();
        AccessDeclaration {
            resources: Box::new([]),
            multi_resources: Box::new([]),
            components: Box::new([]),
            tick_reads: Box::new([]),
            reads_entities: false,
            scope: crate::access::EntityScope {
                with: Box::new([]),
                without: Box::new([]),
            },
            structure: crate::access::StructuralAccess::Insert {
                components,
                partition: self.partition,
            },
            observations: Box::new([]),
        }
    }
}

impl<'run, B: SystemBundle<Shape = B> + 'static> Insert<'run, B> {
    pub(super) fn insert_inner<I: SystemBundle<Shape = B>>(
        &mut self,
        values: I,
    ) -> Result<OwnedEntity<'run>, EcsError> {
        {
            // SAFETY: bind_insert authorizes the entire fixed target and excludes conflicting live views.
            unsafe {
                crate::world::World::insert_from_system(
                    &self.access,
                    self.state.partition,
                    &self.state.ordered_components,
                    self.tick,
                    values,
                )
            }
        }
    }
}
