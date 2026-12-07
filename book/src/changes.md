# 变化检测与生命周期通知

变化过滤回答「活组件自上次观察后有没有变化」。生命周期通知回答「发生过哪些新增、修改或移除」。两套机制独立登记。

## 怎么用

| 需求 | 入口 | 能取到什么 |
| --- | --- | --- |
| 只处理窗口内的活值 | `Query<..., Added<T>>` 或 `Changed<T>` | 当前匹配的数据；过滤不推进通知游标 |
| 观察新增／修改记录 | `AddedReader<T>`、`ChangedReader<T>` | 实体键和时间等通知头；不保证实体仍在 |
| 获取被移出的旧值 | `RemovedReader<T>` | 通知头和旧值短借；不是从当前槽再取一次 |

Reader 用 `read()` 取得固定上界的批次；读取一项推进本读者游标，提前停止保留剩余。`clear()` 跳过当前未读项，只影响此读者。初次订阅从流尾开始；如果组件早于订阅被移除，后来登记的 RemovedReader 不会补收到旧值。没有订阅时，不会为未来读者积存历史；有订阅的旧值在相关读者通过并结束借用后才能回收。

## 关键规则

- `ChangeTick` 是 World 变化标记，和业务模拟时间不同。通常匹配 `(last_run, this_run]`，只在系统成功后更新观察点；首次没有 `last_run`，例如第一次运行可看到仍有效的新增标记，却看不到已过期标记。系统会丢弃过旧观察点；窗口只接受小于 `ChangeTick::MAX_AGE` 的标记（`2^30` 拍）。宿主以 `bind_query_since` 或 `bind_read_query_with_window` 等提供窗口。
- 唯一资源用 `Res::is_added`、`Res::is_changed`（可写参数也有查询方法）检查同一类观察窗口；不会消费通知。
- 取得可写包装不等于修改；可写解引用或显式标记才按协议更新。仅共享读取写查询不会发布变更。跟踪需求启用时初始化现存值的 tick，不补历史通知。
- 单独 `World::reclaim_notifications` 只回收通知；实体销毁还需销毁收束。Removed 旧值用完再结束批次，不能存成独立拥有值。

## 继续阅读

- [查询与实体定位](queries.md)、[阶段入口和按通知唤醒](flows.md)
- 源码：`crates/pi_ecs_core/src/{change_detection,tracking,notification}.rs`、`crates/pi_ecs_schedule/src/notification_reader.rs`；用例：`crates/pi_ecs_schedule/tests/system_params.rs`。
