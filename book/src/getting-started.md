# 快速开始

先创建一个 World、放入一个实体，再读回其中的组件。你不需要先搭调度器。

## 怎么用

在仓库根目录执行：

~~~sh
cargo run --locked --example hello_people
~~~

你会看到三行问候，第一行是 `hello Elaina Proctor!`。如从另一个本地 Cargo 工程引用，指向克隆仓库根目录，例如 `pi_ecs = { path = "../pi_ecs" }`。本工作区设置了 `publish = false`。

~~~rust
use pi_ecs::{entity::AllocationDomain, prelude::*};

#[derive(Component)]
struct Name(&'static str);

fn main() -> Result<(), EcsError> {
    let mut world = World::new()?;
    world.register_component::<Name>(StoragePolicy::IndependentOnly)?;
    world.finish_registration()?;

    world.entity_scope(|scope| {
        let person = scope.insert(AllocationDomain(0), ComponentValue(Name("小林")))?;
        assert_eq!(scope.get::<Name>(person.entity())?.unwrap().0, "小林");
        Ok(())
    })?;
    world.flush_destruction()?;
    world.close()
}
~~~

断言通过时程序正常退出。`ComponentValue` 将普通组件值包装为可安装输入。`person` 在作用域内持有一份强引用；离开时归还，`flush_destruction` 处理候选。键本身不保活实体。

## 继续阅读

- [运行第一个系统](first-system.md)
- [World 与实体生命周期](world.md)
- 仓库示例：`examples/hello_people/main.rs`。
