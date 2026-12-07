# 组件、Bundle 与结构变更

组件描述实体的一个方面。Bundle 把一次结构写的输入组合起来；它并不赋予实体新的业务类型。

## 怎么用

- 普通组件用 `#[derive(Component)]`，宏从 `pi_ecs::prelude` 导入，自动选择 `PlainAccess`。组件类型须满足 `Sized + Send + Sync + 'static`；空结构体也可以作为标记。派生后仍用 `register_component::<T>(policy)` 登记并选择存储。没有需要同表遍历的列时可以先选 `IndependentOnly`。需要自定义访问策略时手写 `impl Component`。
- 单值安装用 `ComponentValue(T)`，多值可用元组；复用结构可派生 `Bundle`。嵌套 Bundle 字段用 `#[bundle(nested)]`；空 Bundle `()` 也能作为空输入。系统参数声明的是静态 `SystemBundle::Shape`；调用可携带同形的短借用输入，同一组组件并不意味着两个独立派生类型具有同一个 Shape。

| 任务 | 宿主 | 系统 |
| --- | --- | --- |
| 创建 | `EntityScope::insert`；重复固定输入可复用 `World::insert_plan` 与 `insert_with` | `Insert<B>`，可用 `InsertConfig` 指定初始分区，默认 0 |
| 增删组件 | `EntityScope::change_archetype`；固定增删可用 `World::alter_state` 和 `bind_alter` | `QueryAlter<Q, F, Add, Remove>` 按查询及静态增删范围编辑 |
| 修改现有值 | `EntityScope::get_mut` | `Query::get_mut` 或 `iter_mut` |

## 关键规则

结构变更要求新增组件不存在、被删组件存在，拒绝重复或交集；改现有值走可变访问。`QueryAlter` 的有效源还要满足普通查询与过滤，迁到目标原型的成员不会因仍满足普通查询而被同一非空增删规则再次枚举。输入值和结构变化在成功操作返回时已经发布，后启动的系统可观察它；无需提交延迟命令。空增删不搬移成员，也不发结构通知。

## 示例：添加和移除速度

例如，已有实体只含 `Position` 时，可给它新增一个独立的速度组件。下面的程序在同一作用域里验证添加、读取和移除三个动作。

~~~rust
use pi_ecs::{entity::AllocationDomain, prelude::*};

#[derive(Component)]
struct Position;
#[derive(Component)]
struct Velocity(i32);

fn main() -> Result<(), EcsError> {
    let mut world = World::new()?;
    world.register_component::<Position>(StoragePolicy::IndependentOnly)?;
    let velocity = world.register_component::<Velocity>(StoragePolicy::IndependentOnly)?;
    world.finish_registration()?;
    world.entity_scope(|scope| {
        let entity = scope.insert(AllocationDomain(0), ComponentValue(Position))?;
        let id = entity.entity();
        scope.change_archetype(id, ComponentValue(Velocity(3)), &[])?;
        assert_eq!(scope.get::<Velocity>(id)?.unwrap().0, 3);
        scope.change_archetype(id, (), &[velocity])?;
        assert!(scope.get::<Velocity>(id)?.is_none());
        Ok(())
    })?;
    world.close()
}
~~~

## 继续阅读

- [创建和更新教程](first-system.md)、[物理布局](storage.md)、[命令队列与结构写的区别](commands.md)
- 源码：`crates/pi_ecs_core/src/{component,bundle,bundle_input,alter}.rs`；用例：`crates/pi_ecs_schedule/tests/{insert,query_alter}.rs`。
