# 统一分区 ECS：实现设计

> **重要：这是设计结果，不会自动实现代码功能。只有用户主动、明确要求实现相应范围（例如“请按此设计实现”），才启动实现流程。**

本文描述仓库当前实现及跨模块约束。[概念](concepts.md)是使用入口和术语索引。精确的类型签名与安全前提以链接的源码为准。

## 支持范围与包边界

宿主持独占 World 借用驱动串行执行。`Executor::new(ExecutionMode::Parallel)` 返回 `Unsupported`，不自动降级。快照捕获与恢复、自动判区插件、并行执行、运行中动态系统请求和外层执行图不属于当前运行契约。宿主显式迁区可用。

| crate | 职责 |
| --- | --- |
| `pi_ecs_types` | 实体键、位置、组件与资源编号、变化时钟及错误报告 |
| `pi_ecs_storage` | Table、列、物理成员、独立存储值及擦除指针与缓冲 |
| `pi_ecs_command` | 命令 Hub、就绪队列、定时与取消 |
| `pi_ecs_core` | World、注册表、逻辑原型、组件策略、运行授权、查询、通知及销毁 |
| `pi_ecs_schedule` | 系统、参数状态、阶段排序、串行 Executor 和 Schedule |
| `pi_ecs_app` | World 所有权、插件、命名 Schedule 与有序关闭 |
| `pi_ecs_macros` | 对外注册 `Component`、`Bundle` 与 `QueryData` 派生 |
| `pi_ecs_partition` | 自动判区的独立接口边界；不承担宿主显式迁区 |
| `pi_ecs` | facade、模块重导出和 prelude |

成员和 feature 传播见 [Cargo.toml](../../Cargo.toml)，公开导出见 [src/lib.rs](../../src/lib.rs) 与 [宏入口](../../crates/pi_ecs_macros/src/lib.rs)。Core 依据注册表决定逻辑结构和释放策略，Storage 管理物理内存；命令服务不持有 World，通知目录和订阅游标由 Core 管理。

## 实体身份、原型与存储

- `Entity` 是 World 本地完整代际键。索引高 12 位为出生域，低 20 位为域内槽；不会因迁区改变。World 默认单分区，构造时可固定配置，最多 4096 个。身份表由 `pi_ecs_storage::EntityStore` 提供：域 0 和可选域 1 内嵌，域 2 起放入盒装切片，不另存域计数。定位不取整表锁；位置按单槽一致发布，强弱计数原子更新，槽回收留给独占收束。出生域不是当前分区；显式迁区只修改位置中的当前分区，不搬值、不产生组件变化。
- `EntityLocation` 包含当前分区与原型成员行、Table 物理行、Table/variant 编号三个字。只有三个字全为最大值才是 `NULL`。`TableId` 与 `VariantId` 各封装一个 `u16`，实现 crates.io 的 `pi_null::Null`；`u16::MAX` 各自保留为空，不能用于发行编号或构造活位置。原型成员与 Table 物理行是不同索引；整理各自更新相应索引和实体位置。裸实体键不证明所属 World，跨 World 同号键不能靠定位识别。
- 基础 Table 和组件类型先登记，再冻结。`ArchetypeId { table, variant }` 以 variant 0 表示基础原型。运行中的创建与结构变更从完整组件集合选表：表组件是该集合的子集，优先覆盖最多的表，同覆盖数按登记顺序；显式原型登记可指定基础表。相同的组合在同一 Table 内复用；显式选不同的表可登记为不同原型，不隐式登记类型。
- `WorldStorage` 按 `TableId` 持有 Table；Table 按 `VariantId` 持有唯一的原型目录。新增原型时，在所属 Table 的发布锁内查重、按目录长度分配编号并准备列，再把元数据和行容器一次追加到所属 Table；注册表只保留登记用的逐 Table 的组合索引。读原型直接按两个编号索引，不取登记锁；迭代器为每个 Table 固定一段已发布前缀。
- Table 与每个原型各有一份 `EntityColumns`，基础原型（variant 0）也有自己的成员目录。列、tick 和原型到 Table 的行映射准备好后才追加 `Entity`；扫描只用成员长度作上界，空实体表示洞。整理按同一行计划搬移成员、列和映射，并修复实体位置。当前结构写仍使用独占授权。
- `Archetype` 拥有成员和本地列；`ArchetypeLayout` 共用 Table 的列布局，并分别记录原型本地列和独立组件的有序 ID。组件来源按需解析，完整集合按 ID 合并遍历。`IndependentOnly` 总走独立存储。`TableEligible` 组件如果被基础 Table 覆盖，按 `table_row` 存在 Table 列；否则按 `archetype_row` 存在原型自己的列。换原型时搬移原型列的保留值和 tick。
- Table 列和原型列首次使用分段桶时，将 `(ArchetypeId, ColumnId)` 加入 WorldStorage 的脏列队列。独占 `World::compact_storage()` 先按行计划填洞，再只合并队列中的列缓冲；Table 列用基础原型编号寻址。
- 行压实由退休行索引选择路径：单洞直接处理，少洞排序前缀中的洞，大量洞扫描前缀。三者都以尾部存活行填最靠前的洞；临时计划只保存实际搬移，不建立全长行映射。Table 行搬移仍须修正各原型的跨行引用。
- 独立组件存储（`IndependentStorage`）按出生域和本地槽定位，值不跟随 Table 行或原型成员行移动。每个出生域使用一个分段数组，域 0、1 内嵌，域 2 起放在 `Box<[SegmentedRawArr]>`；本地槽号直接索引域内数组，桶按需分配。值旁的 `u32` 状态字保存完整发布代际：未发布一律为零，准备只分配容量，发布才写入实体的完整奇数代际；读取必须完全匹配。放弃准备不需要清理槽状态。移出只清本槽，不搬其他值。表删除和成员移出保留洞；`World::compact_storage()` 是宿主显式的物理整理，不是每阶段固定动作，不析构已移出的值，不制造业务变化。
- 取值计划可缓存稳定容器根，不缓存跨结构修改的值和 tick 缓冲。结构维护可修改缓冲布局；维护须等冲突借用结束。实际引用只在取值时对单个槽构造，不能用整列或整 World 的可变引用覆盖已交出的结果。

源码：[实体编码](../../crates/pi_ecs_types/src/entity.rs)、[注册表](../../crates/pi_ecs_core/src/registry.rs)、[物理存储](../../crates/pi_ecs_storage/src/storage.rs)、[列](../../crates/pi_ecs_storage/src/column.rs)、[独立存储映射](../../crates/pi_ecs_storage/src/independent_storage.rs)。

## 门禁、拥有责任与组件策略

- 运行门禁记录宿主读授权、写授权、维护、运行和不可恢复停止等状态。`WorldPin` 与 `WorldWrite` 从宿主独占借用取得受限访问；冲突拒绝，不等待。Drop 释放授权，不刷新通知或隐式整理；泄漏授权不会提前解锁。生命周期保护和组件访问声明各有职责，复制受限描述不会获得新权限。
- `EntityScope` 要求已冻结且可维护的 World，在会话内提供 `try_acquire/get/get_mut/insert/change_archetype`。操作只投影所需字段。组件结果短借当前操作，`OwnedEntity` 绑定整个作用域，可在组件短借结束后用于下一次操作，不得逃逸。组件缺失为 `Ok(None)`；停止或会话失效返回错误。空作用域不额外取 tick。普通错误保留先前成功的操作；局部不可恢复失败先标停，外层即使捕获 panic 也不能恢复为 Idle。
- `WorldWrite` 只提供 `resource_mut`，其资源写共用一次写 tick。`EntityScope::query` 校验访问组合，只绑定当前原型；`EntityScope::bind_query` / `bind_query_since` 安全绑定由 `World::query_state` 或 `query_state_filtered` 创建的 `QueryState`，按次复用缓存和写 tick；`bind_read_query` / `bind_read_query_with_window` 绑定只读查询，不推进写 tick。单组件 `get_mut` 保留直接定位路径。
- `OwnedEntity` 表示一份 strong 责任，`try_clone` 新增一份；`forget` 移交释放责任给调用方。Drop 归还已有责任，strong 归零只登记销毁候选，不递归销毁。Pending 实体在位置隐藏前仍可被正常查询，但不能重新增持。裸键、临时借用与拥有责任不互相替代。
- `Component::Access` 指定 `ComponentPolicy`。`PlainAccess` 给出普通读引用和 `Mut`；关系容器及强弱数组给出各自的访问对象。两种结果寿命区分组件短借与拥有结果有效期。容器头留在组件槽内、节点由 World 池管理；不同头通过节点池短借操作，不构造整个池的独占借用。裸读取不增持，owned 读取增持，pop 移交原责任。
- `OwningPtr` 只携带活值的唯一转移/释放责任，不拥有分配，也不自动析构擦除值。移动使用已登记布局；回调前先移交责任并结束冲突借用，来源分配保活至清偿结束。普通释放与整体清偿均经按实际组件类型登记的唯一策略；没有第二套底层析构路径。

源码：[World](../../crates/pi_ecs_core/src/world.rs)、[作用域](../../crates/pi_ecs_core/src/entity_scope.rs)、[拥有引用](../../crates/pi_ecs_core/src/owned_entity.rs)、[策略](../../crates/pi_ecs_core/src/component.rs)、[关系容器](../../crates/pi_ecs_core/src/entity_container.rs)、[擦除指针](../../crates/pi_ecs_storage/src/ptr.rs)。

## 查询、匹配边界与错误

`#[derive(QueryFilter)]` 将结构体字段按 AND 组合，保留字段中的 OR 和动态过滤；`#[derive(SystemParam)]` 将多个参数组合为一个具名参数。两者均从 `pi_ecs::prelude` 导出，见[派生契约与验收](../derive-composition/design.md)。

`QueryState` 保存长期声明、匹配计划及稳定容器定位，实际取值由本次授权派生的 `FetchAccess` 承担。统一的 `Query<Q, F>` 支持遍历及点查；`Lookup` 只定位，不提供成员遍历。写批量入口在构造结果前拒绝重复实体；流式可变批量结果短借游标。必要组件缺失不匹配；可选组件缺席返回 `None`；有实际槽时仍按真实访问判断冲突。开放 `QueryData` 和 `QueryFilter` 必须如实报告组件、跟踪和活 tick 读取，不能以结构表达式代替用户的动态过滤。

`init_fetch_state` 同时完成范围匹配和稳定来源绑定。Table 范围可返回 `Ready`、`NotMatched` 或 `NeedsVariants`；前两项要求对全表成立，不能拿当前某个变体当证明。原型范围只允许前两项。字段组合保留真实错误；无错误时，不匹配优先于需要逐变体。增量查询按布局版本和已发布原型后缀同步，不能把潜在排序目标当实际缓存项。准备本次访问器时转发原授权和范围，取值时核对目标，不从临时 Fetch 借用扩大结果寿命。纯 Table 查询按成员段扫描；逐原型查询使用成员目录中的实体键和 Table 行映射。普通列读取不逐实体回查位置；需要完整 `EntityLocation` 的 fetch 才读取身份表，同一目标只查一次。

`#[derive(QueryData)]` 接受具名字段结构体，生成同可见性的 `<Name>Item`。字段名和可见性保留，结果类型来自字段真实的 `QueryData::Item<'a, 'w>`。支持生命周期、类型与 const 泛型，`#[query_data(crate = path)]` 可指定 Core 路径。宏将声明、准备和取值委托给同序字段元组，并自动为每个字段生成只读投影，复用同一个具名结果结构；不语法猜测只读性，不遗漏重复访问。只有全部字段实现 `ReadOnlyQueryData` 时组合才实现它。

可恢复错误用带分类的 `EcsError` 报告。组合点查的非法别名为 `InvalidInput`；实体不存在为 `NotFound / NoSuchEntity`，存在但不匹配为 `InvalidInput / NotMatched`。后两者以 `QueryEntityContext` 保存完整实体键。组件引用、位置或授权上的内部不变量失效不伪装成普通缺值。

常用查询类型、数据描述、过滤器和批量结果从 `query` 导入。`Lookup` 共用点查实现，但不声明成员扫描；它与数据是否可写是两个独立维度。

- **需求与验收**：同一个 `Query<&mut T>` 可以用共享借用读取，也可以用独占短借用修改；点查、扫描、批量三条路径一致。读出的类型按组件读策略投影，元组与具名查询保留字段形状，可选缺席仍为 `None`，动态过滤仍生效。只读调用不写值、不更新变化 tick、不发布变更通知；读结果存活时不能取得同一查询的可变结果。固定可变批量拒绝重复键，流式可变批量可依次访问重复键。
- **技术路径**：`QueryData::ReadOnly` 是只读描述，沿用原始 `State`、`FetchState` 和匹配范围。查询绑定只保留一套计划；共享方法压掉写令牌、按投影准备取值器；可变方法短借查询、按原始描述取值。调度声明和追踪登记仍来自原始 `Q`，不根据运行时调用的方法缩小写权限。`QueryIter` 在同一份计划上选择本次取值描述。`EntityScope` 保留不推进时钟的只读绑定，统一类型的 `this_run()` 返回可选写 tick。
- **实现根与检查**：工作区根；壳见下方源码链接，实际查询接线在对应 `*_inner.rs`。`cargo check --workspace --all-targets --locked`、隔离构建目录的原生工作区全量测试（含文档测试）、具名可写投影示例测试、Miri 系统读写投影专项及 Wasm 库/二进制/示例编译均已通过。工作区 zlint 在存储与命令包报告壳文档及委托问题，查询壳未取得独立通过证据。

源码：[查询与声明](../../crates/pi_ecs_core/src/query.rs)、[取值协议](../../crates/pi_ecs_core/src/query_fetch.rs)、[批量实现](../../crates/pi_ecs_core/src/query_batch.rs)、[派生](../../crates/pi_ecs_macros/src/query_data.rs)、[错误类型](../../crates/pi_ecs_types/src/error.rs)。

## 结构写与值安装

| 入口 | 目标与输入 | 时钟 |
| --- | --- | --- |
| `EntityScope::insert` | 从 Bundle 完整集合推原型；显式出生域也是初始分区 | 成功安装使用宿主操作 tick |
| `EntityScope::change_archetype` | 严格增删；新增缺席，移除存在；拒绝重复或交集 | 非空成功修改使用宿主操作 tick |
| `World::alter_state` + `EntityScope::bind_alter` | 宿主预定编号增删集，复用原型转换计划 | 同一绑定共用写 tick |
| `World::insert_plan` + `EntityScope::insert_with` | 固定 Bundle 形状和已发布目标；逐次校验真实输入与来源 | 成功安装使用宿主操作 tick |
| `Insert<B>` | 独立系统参数；完整目标由 B 声明，固定配置分区默认 0；越界在登记时拒绝 | 系统 `this_run` |
| `QueryAlter<Q, F, Add, Remove>` | Q/F 与严格增删条件共同选择转换源，增删类型确定固定行为；Remove 只描述类型，`()` 表示空集合 | 系统 `this_run` |

系统入口依据实际 RunAccess 叶验证 World、布局与访问范围。`SystemBundle::Shape` 只约束调用签名，允许同形短借输入；运行还需比对实际有序类型清单和输入来源。Bundle 直写已准备的目标槽，writer 独立检查实际写入类型、布局、顺序和完成度。可信 `ComponentInput::install` 不能展开；无法确定半槽责任时终止进程。一般的前置错误不修改目标，已安装前缀与未写值各有唯一清偿责任，不为 panic 恢复运行。

Insert 分别认领唯一的 Table 行与原型成员行，直接写值和 tick，再完成两行并发布实体位置。完成可以乱序，扫描只看到连续的已完成前缀；空洞表示放弃的认领，由整理回收。Lookup 用实体位置点查，不依赖扫描前缀；要求必见新实体时，调用方需要明确的先后依赖。首次需要的变体在结构操作中发行。Alter 认领目标成员，并在跨表时认领目标 Table 行；同表保留原物理行。值和 tick 按槽迁移，同一物理列或独立槽不重写。位置更新后退休原成员，跨表时也退休原 Table 行。系统空 Bundle 仍可创建成员；空增删的固定 Alter 仍运行零槽 writer，不搬行、不发通知、不另取 tick。查询式转换游标只扫描有效源成员，源留洞、目标尾部追加；不积攒批处理，不在 Drop 提交。ParamSet 再取成员时可重绑已发布的新变体。

Insert 在发布实体后追加通知时仍有独立停止保护：失败展开先标停，再由局部拥有引用归还 strong；已发布存储由关闭流程唯一清理。

源码：[Bundle](../../crates/pi_ecs_core/src/bundle.rs)、[类型化输入](../../crates/pi_ecs_core/src/bundle_input.rs)、[Insert](../../crates/pi_ecs_core/src/insert.rs)、[Alter](../../crates/pi_ecs_core/src/alter.rs)、[宿主结构入口](../../crates/pi_ecs_core/src/world_inner.rs)。

### 系统 Alter 只枚举转换源

- **匹配**：有效源须满足 Q/F，并且待新增组件全部缺失、待移除组件全部存在。隐式条件进入匹配计划和阶段声明；迁移目标仍计入结构写范围。普通 Query 继续只按自己的 Q/F 匹配。
- **游标**：只交出符合有效源条件、尚可迁移的实体；待销毁、已隐藏及退休行不产出。这里的可转换不保证后续 Bundle、容量或执行时身份检查成功。直接转换仍在提交前校验当前位置和输入。
- **不重访**：非空增删成功后，新原型必不满足同一条规则的隐式条件，即使仍匹配原始 Q/F；因此不靠目标优先排序防止重访。空增删没有额外结构过滤，不搬行，也不追加成员。若使用物理表扫描，取值可全表复用不等于全表都是有效源。
- **验收**：同一批实体中，缺待删组件、已有任一待加组件、待销毁者均不从游标产出；迁移后的实体即使满足原始 Q/F 也不再次产出。空增删沿原查询过滤且不改变成员。

固定 Alter 在准备期按源缓存 `AlterPlan`：目标原型登记描述、源槽搬运映射与新增槽映射。运行时按当前位置取该计划，不逐实体重算映射。首次目标发布按表内登记协议决定实际变体编号。宿主临时变更共用 [结构迁移模块](../../crates/pi_ecs_core/src/structural_change.rs)，只在没有固定计划时按当前源准备。系统参数仍用 `QueryAlter` 表达扫描和结构写能力，内部复用 `QueryState` 的匹配与取值。 同布局刷新只准备新发布的变体后缀；成功后追加计划，失败保留旧索引和扫描进度。游标进入源原型时准备一次过滤器和取值器，逐成员仍核对活位置与动态过滤；结果短借游标，结束后才允许迁移。宿主 Alter 接收实体和运行时组件编号，系统 QueryAlter 另外声明 Q/F 和静态增删、参与调度并提供游标，保留两个明确的入口。

## 系统、阶段与 App

1. App 唯一拥有 World；插件按具体类型安装，`build` 即时执行，可嵌套安装；依赖显式检查。`finish` 完成插件回调、组合验证和注册冻结，不提前初始化系统参数，不消费 Local/多例初值，不分配系统 tick。Ready 的 App 按标签显式运行 Schedule，可在两次运行之间管理系统。Stage 拥有系统实例；Schedule 拥有 Stage 和 Executor。
2. Schedule 建立 World 根运行会话，顺序运行 Stage。Stage 先初始化活动系统、登记参数责任，再应用追踪需求和准备系统。初次初始化失败的实例留在失败状态，需注销替换；不会反复消耗配置。系统绑定同一 World，已成功初始化不重复登记。
3. 阶段入口根据访问声明建图。潜在原型闭包以已发布原型和 Insert 目标为种子，再把 Alter 目标作为潜在源反复推导；逻辑序号不是 `ArchetypeId`，也不提前注册实体或目标。排序缓存按 World 身份、布局代次和原型总量复用；系统增删会撤销缓存。同一 Stage 内刷新后续系统的真实匹配，不重排已经选定的顺序。
4. 读写实际重叠的值、活 tick 和资源按写先读推导；对组件来说，双方共享的逻辑原型还必须实际含有该组件。结构成员变化与通知发布分别按成员范围和流判断；纯实体查询也有成员访问。同表 Insert 可以和另一 Insert 或 Lookup 同波次，覆盖表列、原型本地列和独立存储。独立后端的出生域目录在 World 冻结时确定，按需初始化域并按实体槽原子发布代际。重叠成员扫描仍受排斥。Lookup 只声明点查范围：与 Alter 源匹配则互斥，只与目标匹配可同波次。两个 Alter 的源重叠仍互斥。双向要求按登记顺序，多系统成环时整个 Stage 按登记顺序执行，不重跑系统。冲突图及拓扑处理复用 `pi_graph`。`StageWritePolicy::Concurrent` 允许兼容的写者同波次；`Ordered` 对没有其他依赖的同流发布者，以及触及同一物理表的结构写或共享出生域的 Insert，按登记顺序排序。并行执行器尚未启用。
5. `AccessTree` 区分叶、同时组合与独占分时组合。同时组合拒绝结构写与独立成员/定位、值、活 tick、相关通知读取或另一结构写的冲突；`ParamSet` 用独占短借依次取成员，逐次重绑，对外声明全部潜在访问。系统在真实绑定上使用 `last_run/this_run`，成功才推进运行观察点；跳过或准备失败不推进。
6. Stage 成功退出后统一回收通知和销毁候选；失败不补正常维护，不继续后续 Stage。普通错误结束健康的根会话，原先完成的修改保留；不可恢复失败保持 Stopped，App 进入失败态。宿主重试是新一轮调用，不从失败处续跑。

唯一资源的插入、替换、移出是 宿主维护操作，读取和修改经过 `WorldPin/WorldWrite` 或系统授权。Local 由系统参数拥有，不记录变化 tick。多例生产槽按系统身份和参数叶序登记，由稳定槽身份重绑；物理偏移随结构版本验证，不能靠当前数量判断。系统注销清偿生产者、Local、跟踪需求和订阅。

源码：[App](../../crates/pi_ecs_app/src/app.rs)、[Schedule](../../crates/pi_ecs_schedule/src/schedule.rs)、[Stage](../../crates/pi_ecs_schedule/src/stage.rs)、[排序](../../crates/pi_ecs_schedule/src/stage_plan_inner.rs)、[系统参数](../../crates/pi_ecs_schedule/src/system_param.rs)、[访问声明](../../crates/pi_ecs_core/src/access.rs)、[资源](../../crates/pi_ecs_core/src/resource.rs)。

## 变化、通知、销毁与关闭

- World 时钟从 1 开始，公开的 `ChangeTick::get()` 在 `u32::MAX` 后跳回 1。未标记的组件 tick 用 `None`（零）表示。`ChangeTick` 和 `Option<ChangeTick>` 都占 4 字节。`ChangeWindow` 按回绕年龄判断左开右闭区间；年龄达到 `2^30` 拍的标记过期。World 每 `2^29` 拍在无活借用时维护存量标记，调度器丢弃过期游标。首次观察只匹配仍有效的标记；外部调用方不得跨半圈复用自行保存的窗口。宿主变化查询显式传窗口或传 `last_run`。`World::read_change_tick` 读取时钟，不是写入屏障。追踪按登记需求应用，启用时为现存值初始化 tick，不补历史通知。取得写对象不等于修改；可写解引用、显式标记或成功的容器变更按协议更新 tick 和通知。
- Added、Changed、Removed 是按组件和种类独立的流。每流序号单调、不回绕，前缀回收不重编号。Reader 持自己的订阅游标；Added/Changed 返回通知头，不保证消费时实体还存在。RemovedBatch 的旧值短借批次，旧值不从当前实体槽重取。
- Removed 发布先准备通知头容量，再转移旧值；取责成功后完整发布头和尾界。无订阅时把原 `OwningPtr` 交回调用方释放，不复制析构责任。同流动态借用冲突、容量或发布不变量失败走停止策略；组件 Changed 的通知通道携带同源门禁，即使作用域内部捕获失败也不恢复。旧值回收只释放所有读者游标之前的前缀，慢读者保留历史。
- 成功的销毁收束先处理通知前缀，再取待销毁批次。每批按出生域和完整键排序；销毁先隐藏位置，按登记顺序移出组件，转交 Removed 或释放，没有回调递归销毁。新归零进入后续批次；回收身份候选按首次登记顺序去重，等整轮清理完成后回收。同一销毁轮共享写 tick；只有通知/身份回收不另取销毁 tick。单独 `reclaim_notifications` 不销毁实体。
- App 关闭先注销调度系统与参数，释放调度和插件，再关闭 World。World 先关闭命令服务，再用 `WholeState` 清偿 Table、独立存储、Removed、唯一资源、多例及默认值；强环不必先归零。整体清偿逐份交还责任，不新增待销毁/回收登记，不产生业务通知。已移出的值不会由底层补析构。重复关闭幂等，Drop 复用关闭；不能安全完成的关闭故障终止进程。

源码：[变化检测](../../crates/pi_ecs_core/src/change_detection.rs)、[通知流](../../crates/pi_ecs_core/src/notification.rs)、[Reader](../../crates/pi_ecs_schedule/src/notification_reader.rs)、[销毁](../../crates/pi_ecs_core/src/destruction.rs)、[关闭](../../crates/pi_ecs_core/src/shutdown.rs)。 同流发布者由流内短锁串行追加，不因通知排序整个系统；读者与发布者仍排斥。

## 类型化命令

`CommandHub` 管理类型队列、容量、服务代次和模拟时间。`send` 接受后进入就绪队列；`schedule_at` 的期限已到则直接就绪，否则由单调递增的 `advance` 推进可见性。`cancel` 只取消仍待定时交付且与队列匹配的项，不能取消已就绪项；失败发送把原 payload 交回。接收资格唯一；`read` 固定当前已就绪尾界，批次只消费该尾界前的项，取出的 payload 归调用方，未取出的项留待下次读取。Sender/Receiver 持独立队列和控制状态，不保活 World；Hub 关闭撤销旧句柄并清偿剩余已接收 payload。发送端可以跨线程提交；模拟时间跟组件变化 tick 是不同的时钟。

源码：[命令队列](../../crates/pi_ecs_command/src/command.rs)、[World 命令入口](../../crates/pi_ecs_core/src/command.rs)。
