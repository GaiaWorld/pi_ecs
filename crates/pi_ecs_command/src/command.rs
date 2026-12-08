//! World 拥有的类型化即时命令队列。
#[path = "command_inner.rs"]
mod command_inner;
use pi_ecs_types::error::EcsError;
use std::sync::{Arc, Mutex, RwLock};
/// 提交失败交还 payload，不静默丢失调用方所有权。
pub struct CommandSendError<C> {
    /// 未登记/已关闭/容量或期限校验错误。
    pub error: EcsError,
    /// 未接收的原命令。
    pub command: C,
}
/// Hub 独占的类型目录；句柄只共享控制与队列，不强持目录或 World。
pub(crate) struct CommandEndpoint {
    /// 共享控制协调关闭与时钟，句柄不保活 World。
    pub(crate) control: Arc<CommandControl>,
    /// 仅创建句柄和登记时查目录；各类型队列独立锁定。
    pub(crate) queues: std::collections::HashMap<std::any::TypeId, QueueEntry>,
}
/// World 拥有的命令服务，具体存储可由资源承载，不让插件重复实现生命周期协议。
pub struct CommandHub {
    /// Hub 唯一拥有目录；句柄只保活 control 与类型化队列，不保活此目录。
    pub(crate) endpoint: CommandEndpoint,
}
/// 同一时刻的队列选择元数据，不授予消费资格。
pub struct CommandQueueStatus {
    /// 当前是否有可消费的就绪消息；仅定时未到期项不算就绪。
    pub ready: bool,
    /// 当前有效消费资格编号；同一队列内不复用，None 表示无人领取。
    pub receiver_claim: Option<u64>,
}
impl CommandHub {
    /// # 用途
    /// 检查任一类型化队列是否仍有有效 Receiver；不消费消息、不检查 Sender 数量。
    pub fn has_receiver_claims(&self) -> bool {
        self.has_receiver_claims_inner()
    }
    /// # 用途
    /// 只读查询已登记 C 的就绪和资格；未登记或关闭返回错误。
    /// 不读取 payload、不推进定时器，也不创建 sender/receiver。
    pub fn queue_status<C: Send + 'static>(&self) -> Result<CommandQueueStatus, EcsError> {
        self.queue_status_inner::<C>()
    }
    /// # 用途
    /// 建立关闭截点并丢弃已接收的就绪/延迟 payload，不调用命令处理器。
    /// 截点后外部 Sender 即使保活队列也拒绝提交并返回原 payload，Receiver 不再消费。
    /// 完整关闭后幂等；清理期间不得持内部借用跨 payload 析构，重入提交必须见已关闭。
    /// 不分配模拟/变化 tick；析构 panic 不支持重试已移出的 payload，外围关闭保持停止。
    pub fn close(&mut self) {
        // 设计已确认：先全局关闭接收与消费，再逐队列移出全部值；
        // 每队列释放状态短借后才析构移出的值，用户 Drop 重入必须见关闭。
        // 析构 panic 不重试已移出值，尚存队列依普通所有权最终清理。
        self.close_inner()
    }
    /// 构造独立命令服务；分配失败返回错误，不发布半入口，不持有 World。
    pub fn new() -> Result<Self, EcsError> {
        Self::new_inner()
    }
    /// # 用途
    /// 阶段前按 C 登记队列与 capacity；同容量重复幂等，不同容量拒绝，不运行中调整。
    /// 有限容量按就绪+延迟 payload 总数计，无限仍受 usize/序号/内存上限约束；失败保持旧登记。
    pub fn register<C: Send + 'static>(
        &mut self,
        capacity: CommandCapacity,
    ) -> Result<(), EcsError> {
        self.register_inner::<C>(capacity)
    }
    /// 仅为已登记且未关闭队列创建发送端，失败不改服务。
    pub fn sender<C: Send + 'static>(&self) -> Result<CommandSender<C>, EcsError> {
        self.sender_inner::<C>()
    }
    /// 阶段前领取 C 的唯一消费资格，冲突返回错误且不清队列。
    pub fn receiver<C: Send + 'static>(&mut self) -> Result<CommandReceiver<C>, EcsError> {
        self.receiver_inner::<C>()
    }
}
/// 多生产者提交句柄。
pub struct CommandSender<C: Send + 'static> {
    /// 直接持类型化队列和共享控制，不逐 send 查 TypeId。
    pub(crate) queue: Arc<CommandQueue<C>>,
}
impl<C: Send + 'static> CommandSender<C> {
    /// command 被服务接收即入队可见，不代表业务成功；没有活消费者仍可保留。
    /// 失败返回原 payload；跨生产者到达顺序不承诺模拟确定性。
    pub fn send(&self, command: C) -> Result<(), CommandSendError<C>> {
        // 设计已确认：先校验关闭、容量、命令身份与最坏就绪序号空间；
        // 为全部未消费项预留就绪索引，再发布唯一 payload 与即时索引。
        // 正常拒绝不发布状态，解除短借后交还原输入；分配失败不保证恢复。
        self.send_inner(command)
    }
}
/// 唯一消费资格，不 Clone；注销只交还资格，不自动清空队列。
pub struct CommandReceiver<C: Send + 'static> {
    /// 本队列中永不复用的此次消费资格编号。
    pub(crate) claim: u64,
    /// 唯一消费资格所在的类型化队列，不保活 Hub 目录或 World。
    pub(crate) queue: Arc<CommandQueue<C>>,
}
impl<C: Send + 'static> CommandReceiver<C> {
    /// # 用途
    /// 创建只可消费的短借视图，不交出可替换的拥有句柄。
    pub fn view(&mut self) -> CommandRead<'_, C> {
        self.view_inner()
    }
    /// # 用途
    /// 返回当前句柄拥有的消费资格编号；仅在同源队列和代次内比较。
    pub fn claim_id(&self) -> u64 {
        self.claim
    }
    /// 固定当前可见上界；借用 self 排除第二个并发批次，不跨用户代码持队列借用。
    /// next 取得 C 即出队，无业务 ack；早停/drop 保留未返回项，新显现项留给下批。
    pub fn read(&mut self) -> Result<CommandBatch<'_, C>, EcsError> {
        self.read_inner()
    }
}
/// 系统参数使用的短借消费能力；不公开拥有句柄或 DerefMut。
pub struct CommandRead<'a, C: Send + 'static> {
    /// 只在本次参数借用内保活，不能由调用者替换。
    pub(crate) receiver: &'a mut CommandReceiver<C>,
}
impl<C: Send + 'static> CommandRead<'_, C> {
    /// # 用途
    /// 固定本批可见上界并消费；批次结束前不能再次读取。
    pub fn read(&mut self) -> Result<CommandBatch<'_, C>, EcsError> {
        self.receiver.read()
    }
}
/// 一次有限的拥有型消费迭代，不读取/修改 World 组件。
pub struct CommandBatch<'a, C: Send + 'static> {
    /// 独占借用唯一消费资格。
    pub(crate) receiver: &'a mut CommandReceiver<C>,
    /// 本批就绪序号上界，不是存储槽下标。
    pub(crate) end: u64,
}
impl<C: Send + 'static> Iterator for CommandBatch<'_, C> {
    type Item = C;
    /// 返回即转移所有权并释放容量；后续处理失败不自动重新入队。
    /// 关闭后返回 None；每次只在短借内移出一个值，新发送项不越过本批上界。
    fn next(&mut self) -> Option<C> {
        self.next_inner()
    }
}
impl<C: Send + 'static> Drop for CommandReceiver<C> {
    /// 交还消费资格，不丢弃尚未消费命令。
    fn drop(&mut self) {
        self.receiver_drop_inner()
    }
}
// 广播订阅：多个独立游标读取 &C，全部消费且无借用后回收，需 C:Send+Sync。
// 快照规划保存未消费的即时命令与顺序；应用定时状态独立保存。
// 快照复制/恢复、消费资格重绑与广播接口延期；本轮不提供对应能力。
// fory 为计划编解码选择，未引入依赖或验证版本；本地类型化命令不强制编解码。
// 任意结构修改由普通命令处理系统在专门阶段执行，队列不授予 World 写权限，不设特殊结构命令队列。

/// # 用途
/// 每类型未消费 payload 的总数上限；不是字节预算，不包括 next 已转给用户的值。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandCapacity {
    /// 限制未消费命令总条数；满时立即交还输入，不阻塞或覆盖。
    Bounded(
        /// 非零最大条数。
        std::num::NonZeroUsize,
    ),
    /// 不设业务条数上限，仍校验索引/序号溢出；不承诺不会耗尽内存。
    Unbounded,
}
/// # 用途
/// 生命周期读锁可共享；宿主独占关闭。
pub(crate) struct CommandControl {
    /// # 用途
    /// 队列操作持共享读锁，宿主关闭持独占写锁，避免操作越过关闭边界。
    pub(crate) lifecycle: RwLock<CommandLifecycle>,
}

/// # 用途
/// 同一命令目录及其队列共享的关闭状态，由生命周期锁保护。
pub(crate) struct CommandLifecycle {
    /// # 用途
    /// 为 true 时拒绝后续队列操作；宿主关闭后不重新打开。
    pub(crate) closed: bool,
}
/// # 用途
/// 目录中的一个类型化队列及只处理索引/清理的擦除操作；不逐命令 Box<dyn Any>。
pub(crate) struct QueueEntry {
    /// 用已登记类型读取本队列唯一消费资格的占用状态。
    pub(crate) receiver_claimed: fn(&dyn std::any::Any) -> bool,
    /// 唯一保存 Arc<CommandQueue<C>>，创建句柄时校验真实 C 后克隆该 Share。
    pub(crate) typed: Box<dyn std::any::Any + Send + Sync>,
    /// 从 typed 移出并清空全部 payload，解除短借后才析构；禁止在借用中调用 C::drop。
    pub(crate) detach: fn(&dyn std::any::Any) -> Box<dyn std::any::Any + Send>,
}
/// # 用途
/// 单类型队列句柄；固定控制与身份在短借外，payload 状态按操作短借。
pub(crate) struct CommandQueue<C> {
    /// 关闭门禁，晚存活句柄只保活它，不保活 World。
    pub(crate) control: Arc<CommandControl>,
    /// 固定容量策略，不因克隆 Sender 或更换 Receiver 改变。
    pub(crate) capacity: CommandCapacity,
    /// 每次操作短借；转交或析构 payload 前必须释放 guard，不持借用跨批次用户代码。
    pub(crate) state: Mutex<CommandQueueState<C>>,
}
/// # 用途
/// 保存已接收的命令和批次边界。
pub(crate) struct CommandQueueState<C> {
    /// FIFO；每个值与提交序号一起保存。
    pub(crate) ready: std::collections::VecDeque<(u64, C)>,
    /// 下一提交序号，同时是新批次的排他上界。
    pub(crate) next_ready: u64,
    /// 一个 Receiver 独占资格，Drop 归还，不清空队列；forget 只泄漏资格。
    pub(crate) occupied: bool,
    /// 最近发行的接收编号；释放不倒退，耗尽拒绝新领取。
    pub(crate) last_receiver_claim: u64,
}
impl<C: Send + 'static> Clone for CommandSender<C> {
    /// # 用途
    /// 仅复制原队列句柄，不复制 C、不取得消费资格。
    fn clone(&self) -> Self {
        self.clone_inner()
    }
}
impl Drop for CommandHub {
    /// # 用途
    /// 未显式关闭时复用 close，先关闭控制再逐队列移出清理，不留存活 Sender 可继续接收。
    /// payload 析构期间不得持内部借用；析构 panic 不支持半关闭重试。
    fn drop(&mut self) {
        self.drop_inner()
    }
}
