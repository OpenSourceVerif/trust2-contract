# 从 ULLBC-PCG 生成 LLBC 资源谓词

## 1. 看 Rust 代码，找出这一行需要的资源

[带全部标注的 Rust 源文件](ullbc-pcg-resource-examples.rs) 把同一函数的各步放在一起。原例和**扩展**中的 **`//@`** 是拟写的 LLBC 资源规约，现有工具把这些行当作 Rust 注释。PCG 提供借用关系和访问能力，规约层选择份额，值来自程序语义或函数契约。行末的 `// see 1.2` 表示这条断言已在 1.2 解释。`assert` 表示在该位置要证明的资源。示例只写本步关注的部分，不重复计算同一份资源。完整 BNF 见 3.1，[逐例运行结果](evidence/ullbc-pcg-spec-20261224.json) 见第 4 节。

### 1.1 第一次写入 x，先要有可写的存储

~~~rust
let mut x: i32;
//@ assert Storage(i32, loc(x), Full)
x = 0;
~~~

**`Storage(T, p, π)`** 表示持有一块可存放 T 类型对象的存储。它只说明对这块存储有什么权限，尚未说明里面是否已有可读的值。

- `T` 是准备存入的对象类型。
- `p` 是这块存储的逻辑位置。
- `π` 是当前持有的存储份额。本文用完整份额支持写入。

**[本例](ullbc-pcg-resource-examples.rs#L8)**　执行 `x = 0;` 前，x 已有一个能容纳 i32 的存储位置，当前持有向这里写入 0 所需的完整权限。

- **`loc(x)`** 取变量 x 自身的存储位置。即使 x 还没有值，也可以指明这个位置。
- **`Full`** 是这块存储的完整份额。它满足写入所需的资源条件。读取还要求值已初始化，重新赋值还要符合 Rust 对绑定的限制。

为显示这次检查，代码把原例的 `let mut x = 0;` 拆成声明和赋值。下面的程序点编号沿用原始样本。

**PCG 依据**　[mutable_borrow.ullbc](../ullbc-pcg/tests/fixtures/mutable_borrow.ullbc) 中，MIR `bb0[0]` 对应 ULLBC `bb0[1]` 的 `StorageLive(_1)`，`_1` 就是 x。PCG 记录分配。[赋值规则](../ullbc-pcg/src/pcg/triple.rs#L73) 对目标要求写入前有 W（可覆写），完成后给出 E（独占读写）。这里的 `Full` 来自新分配给 x 的完整存储。把声明改成 `let x: i32;`，首次写入仍需要 `Full`。

**扩展**　[什么时候只持有半份存储？](ullbc-pcg-resource-examples.rs#L120) `Storage(i32, loc(slot), 1/2)` 表示一条路径只持有这块存储的一半权限。`a` 和 `b` 各一半，`**` 是分离合取，表示同时持有这两份相容的资源。两份权限都覆盖整个槽。

~~~rust
pub fn share_slot() -> bool {
    let mut slot = std::mem::MaybeUninit::<i32>::uninit();
    let a = &slot;
    let b = &slot;
    //@ assert Storage(i32, loc(slot), 1/2) ** Storage(i32, loc(slot), 1/2)
    let same = std::ptr::eq(a, b);
    //@ assert Storage(i32, loc(slot), Full)
    slot.write(0);
    same
}
~~~

`MaybeUninit<i32>` 允许先持有能容纳 i32 的存储，暂时不放入有效整数。两条路径只比较地址，单凭任何一份都不能读取整数或写入。最后一次使用 a 和 b 后，收回两份才能为 `slot.write(0)` 建立 `Full`。这里按 [Rust 的布局保证](https://doc.rust-lang.org/std/mem/union.MaybeUninit.html#layout) 描述槽内存储。规约还需为 `MaybeUninit` 提供包装类型与内部槽之间的转换规则。布局相同本身推不出这个转换。等分是规约的选择，单凭地址比较也不要求分成两半。

### 1.2 写入完成后，x 变成可以读取的对象

~~~rust
let mut x = 0;
//@ assert Own(i32, loc(x), v, Full)
let r = &mut x;
~~~

**`Own(T, p, v, π)`** 表示持有一个已初始化的对象，并知道它当前的值。和 `Storage` 相比，`Own` 多记录了一个值快照。

- `T` 是对象类型。
- `p` 是对象所在的位置。
- `v` 是对象在这一时刻的值，称为快照。
- `π` 是对该对象持有的权限份额。

**[本例](ullbc-pcg-resource-examples.rs#L11)**　借出 x 之前，x 中已经存有一个可以读写的 i32。这里 **`v = 0`** 来自初始化语句 `let mut x = 0;`。

**PCG 依据**　初始化赋值的 MIR `bb0[1]` 对应 ULLBC `bb0[2]`。赋值后 x 已初始化且具有 E（独占读写）。创建普通可变借用的 `PreOperands` 又要求 x 具有 E，因此生成器选择 **`Own`**。

**扩展**　[初值来自参数，快照填什么？](ullbc-pcg-resource-examples.rs#L132) 把常量 0 改成函数参数 n，同时把类型换成 i64。

~~~rust
pub fn from_input(n: i64) -> i64 {
    let x = n;
    //@ assert Own(i64, loc(x), n, Full)
    x
}
~~~

`Own` 的第一个参数跟随 x 的类型，第三个参数取赋值右侧的 n。即使编译时不知道 n 的数值，仍可记录 x 和 n 的值相同。

### 1.3 借给 r 后，引用槽里保存什么

~~~rust
let mut x = 0;
//@ assert Own(i32, loc(x), v, Full)  // see 1.2
let r = &mut x;
//@ assert Ref(mut, i32, loc(r), loc(x), unit)
~~~

**`Ref(k, T, s, p, m)`** 描述存放引用本身的槽。它记录引用指向哪里，目标对象的读写资源单独计算。

- `k` 是引用种类，`mut` 表示可变引用，`shared` 表示共享引用。
- `T` 是引用指向的对象类型。
- `s` 是存放引用的槽的位置。
- `p` 是槽中保存的目标位置。
- `m` 是指针元数据，例如切片的长度。

**[本例](ullbc-pcg-resource-examples.rs#L14)**　借用前的 `Own` 检查能否独占访问 x。执行 `let r = &mut x;` 后，`Ref` 记录 r 保存了指向 x 的可变引用。借用期间，对 x 的访问要经过 r。第三个参数 `loc(r)` 指向引用槽，第四个参数 `loc(x)` 指向整数。**`unit`** 表示这里不需要额外的元数据，因为 i32 的大小固定。

**PCG 依据**　MIR 与 ULLBC 的位置在本例均为 `bb0[4]`，操作是 `_2 = &mut _1`。loan 0 在这里建立。PCG 的 `PostOperands` 先撤去直接访问 x 的能力，[`PostMain`](../ullbc-pcg/tests/mutable_borrow.rs#L82) 才把 x 连到 r 的生命周期投影，目标槽 r 完成初始化。生成器用借用源填目标地址，用接收引用的变量填槽地址。

**扩展**　[目标换成共享切片，元数据还用 `unit` 吗？](ullbc-pcg-resource-examples.rs#L139) 这里 r 指向整个三元素切片。

~~~rust
let xs = [10, 20, 30];
let r: &[i32] = &xs;
//@ assert Ref(shared, [i32], loc(r), index(loc(xs), 0), 3)
r.len()
~~~

`shared` 来自共享借用，`[i32]` 来自目标类型。`index(a, i)` 表示起始位置 a 的第 i 个元素的位置。第四个参数指向首元素，第五个参数 3 是切片长度，按元素计数。

### 1.4 通过 r 写入，使用的是哪份资源

~~~rust
let mut x = 0;
//@ assert Own(i32, loc(x), v, Full)  // see 1.2
let r = &mut x;
//@ assert Ref(mut, i32, loc(r), loc(x), unit)  // see 1.3
//@ assert Own(i32, addr(r), v, Full)
*r = 1;
~~~

**`addr(r)`** 取出引用 r 保存的目标位置。`loc(r)` 和 `addr(r)` 在上一例的 `Ref` 中分别对应第三个和第四个参数。

**[本例](ullbc-pcg-resource-examples.rs#L16)**　`addr(r) = loc(x)`，所以 `Own(i32, addr(r), v, Full)` 指向 1.2 中的同一个整数。借用期间，`Full` 由 `*r` 使用，不能再给 x 单独算一份。写入 1 之前，v 仍为 0。

**PCG 依据**　MIR `bb0[6]` 对应 ULLBC `bb0[5]` 的 `(*_2) = const 1`。[阶段内动作测试](../ullbc-pcg/tests/mutable_borrow.rs#L128) 显示，`PreMain` 的 `AddEdge(Deref)` 刚完成时，`*r` 尚无能力。紧接着的 `LabelProjection` 才令 `*r` 取得 E。上面的 `Own` 放在此时，随后 `PrepareWrite` 将 E 降为 W。只看阶段末尾会漏掉 E。

**扩展**　[只读 `*r` 也需要 `Full` 吗？](ullbc-pcg-resource-examples.rs#L147) 把可变引用改成共享引用，只读取整数。

~~~rust
pub fn read_half() -> i32 {
    let x = 7;
    let r = &x;
    //@ assert Own(i32, addr(r), 7, 1/2)
    *r
}
~~~

这里给 r 分配半份，另一半保留在借出方。`Own` 仍记录当前值 7。半份足够支持这次读取，不能凭它执行 `*r = 1`。

### 1.5 r 还没有离开作用域，为什么又能读 x

~~~rust
let mut x = 0;
//@ assert Own(i32, loc(x), v, Full)  // see 1.2
let r = &mut x;
//@ assert Ref(mut, i32, loc(r), loc(x), unit)  // see 1.3
//@ assert Own(i32, addr(r), v, Full)  // see 1.4
*r = 1;
//@ assert Own(i32, loc(x), v_now, Full)
x
~~~

**[本例](ullbc-pcg-resource-examples.rs#L19)**　`v` 是借出时的值 0，**`v_now`** 是恢复 x 权限时的值。`*r = 1` 把同一位置的值更新为 1，所以 `v_now = 1`。两者记录不同程序点的快照。这里没有在借用建立时引入表示未来值的 prophecy 变量。

**PCG 依据**　MIR `bb0[7]` 对应 ULLBC `bb0[6]` 的 `_0 = copy _1`。进入该点时 loan 0 已不在作用域内。[`PreOperands`](../ullbc-pcg/tests/mutable_borrow.rs#L180) 先移除 Deref，再回收 Borrow 并恢复 x 的 E。`StorageDead(r)` 到 ULLBC `bb0[7]` 才发生。[同一例子的四阶段说明](../ullbc-pcg/README.md)

**扩展**　[如果 r 后面还要用一次呢？](ullbc-pcg-resource-examples.rs#L155) 把最后一次写入推迟到 `*r = 2`。

~~~rust
let mut x = 0;
let r = &mut x;
*r = 1;
//@ assert Own(i32, addr(r), 1, Full)
*r = 2;
//@ assert Own(i32, loc(x), 2, Full)
x
~~~

第一次写完后仍要通过 `addr(r)` 使用资源。直到第二次写完并结束借用，才经 `loc(x)` 取回它。快照也从 1 更新为 2。

### 1.6 共享引用复制后，两个使用者怎样读同一个 x

~~~rust
pub fn shared_aliases() -> i32 {
    let x = 7;
    //@ assert Own(i32, loc(x), v, Full)  // see 1.2
    let r = &x;
    let s = r;
    //@ assert Read(i32, loc(x), v, πr) ** Read(i32, loc(x), v, πs)
    let _first = *r;
    *s
}
~~~

**`Read(T, p, v, π)`** 表示可以通过这份资源读取对象的当前值。持有者不能凭这份读权限修改对象。

- `T` 是被读对象的类型，`p` 是对象所在的位置。
- `v` 是读取时的值快照。
- `π` 是分给这条访问路径的可读份额。

**[本例](ullbc-pcg-resource-examples.rs#L29)**　`let x = 7;` 没有 `mut`，借出前仍持有 `Full`。`r` 和 `s` 共享对 x 的读取，两项中的 `v` 都是 7。`πr` 和 `πs` 分别是分给这两条路径的读份额。若把 `Full` 记为 1，可以各分 1/2，也可以保留一部分。两份都必须大于 0，且 `πr + πs ≤ 1`。

**PCG 依据**　[shared_aliases](../ullbc-pcg/tests/fixtures/borrows.rs#L31) 的 [ULLBC 样本](../ullbc-pcg/tests/fixtures/borrows.ullbc) 在 `bb0[4]` 建立共享借用，在 `bb0[6]` 复制引用。复制对应 MIR `bb0[7]`。[共享借用规则](../ullbc-pcg/src/pcg/triple.rs#L49) 对 x 要求 R（只读）。引用复制使两条路径都需要读权限。具体比例由规约选择，PCG 不输出分数。

**扩展**　[三个引用要分成三等份吗？](ullbc-pcg-resource-examples.rs#L166) 下面给 r、s、t 各分配三分之一。

~~~rust
let x = 7;
let r = &x;
let s = r;
let t = s;
//@ assert Read(i32, loc(x), 7, 1/3) ** Read(i32, loc(x), 7, 1/3)
//@     ** Read(i32, loc(x), 7, 1/3)
*r + *s + *t
~~~

也可按 `1/2、1/4、1/4` 分配。三份 `Read` 必须记录同一个值 7，各自为正且总和不超过 1。引用的数量决定这里有几条读路径，具体比例由规约选择。

### 1.7 引用被移动后，资源由谁使用

~~~rust
pub fn moved_reference() -> i32 {
    let mut x = 0;
    //@ assert Own(i32, loc(x), v, Full)  // see 1.2
    let r = &mut x;
    //@ assert Ref(mut, i32, loc(r), loc(x), unit)  // see 1.3
    let s = r;
    //@ assert Own(i32, addr(s), v, Full)
    *s = 3;
    x
}
~~~

**[本例](ullbc-pcg-resource-examples.rs#L41)**　`addr(s)` 等于移动前的 `addr(r)`。写入 3 前，s 接手了指向 x 的资源，`v = 0`。此时 r 已被移走，不能再经它访问 x。

**PCG 依据**　[moved_reference](../ullbc-pcg/tests/fixtures/borrows.rs#L18) 的 MIR `bb0[7]` 对应 ULLBC `bb0[6]` 的 `_3=move _2`。Move 使原引用槽从 E 转到 W，借用依赖随引用值转移。解析 `addr(s)` 时用移动前保存的 r 的目标。若引用后来被覆盖，仍按原版本查找借用来源。

**扩展**　[移动后给 r 重新赋值，s 会改指向吗？](ullbc-pcg-resource-examples.rs#L177) 将 r 移给 s 后，再让 r 指向 y。

~~~rust
let (mut x, mut y) = (0, 1);
let mut r = &mut x;
let s = r;
r = &mut y;
//@ assert Own(i32, addr(s), 0, Full) ** Own(i32, addr(r), 1, Full)
*s = 3;
*r = 4;
(x, y)
~~~

`addr(s)` 仍指向 x，值为 0。新的 `addr(r)` 指向 y，值为 1。两份 `Own` 都能取 `Full`，因为它们覆盖不同的整数。生成时必须按移动前的 r 解析 s。

### 1.8 重借用时，为什么要先收回 s

~~~rust
pub fn reborrow() -> i32 {
    let mut x = 0;
    //@ assert Own(i32, loc(x), v, Full)  // see 1.2
    let r = &mut x;
    //@ assert Ref(mut, i32, loc(r), loc(x), unit)  // see 1.3
    let s = &mut *r;
    //@ assert Own(i32, addr(s), v, Full)
    *s = 1;
    x
}
~~~

**[本例](ullbc-pcg-resource-examples.rs#L53)**　这条 `Own` 与 1.7 相同，但 `s = &mut *r` 只暂时借出目标。s 的子借用结束后，才可能重新经 r 使用这份资源。

**PCG 依据**　[reborrow](../ullbc-pcg/tests/fixtures/cfg_borrows.rs#L45) 的 MIR `bb0[7]` 对应 [ULLBC](../ullbc-pcg/tests/fixtures/cfg_borrows.ullbc) `bb0[6]`。新借用源是 `*r`，loan 集合从 `{0}` 变为 `{0,1}`。借用图中有父子依赖，生成器保留其恢复顺序。**只把上面的 Own 存入 LLBC 会丢掉移动与重借用的区别。**

**扩展**　[子借用只读，何时能再经 r 写入？](ullbc-pcg-resource-examples.rs#L189) 把 `&mut *r` 改成 `&*r`，读取后再通过父引用写入。

~~~rust
let mut x = 0;
let r = &mut x;
let s = &*r;
let old = *s;
//@ assert Own(i32, addr(r), 0, Full)
*r = old + 1;
x
~~~

`*s` 是子引用的最后一次使用。回收子借用后，父路径重新获得完整的 `Own`。子借用期间没有写入，快照仍为 0。

### 1.9 借出 p.x 时，p.y 的资源在哪里

~~~rust
pub fn change(mut p: Pair) -> Pair {
    let r = &mut p.x;
    //@ assert Own(i32, field(loc(p),y), vy, Full)
    *r = 7;
    p
}
~~~

**`field(a, f)`** 表示从一个结构体的位置找到它的某个字段的位置。`a` 是结构体的位置，`f` 是字段名。

**[本例](ullbc-pcg-resource-examples.rs#L66)**　`Pair` 有 x、y 两个 i32 字段。`field(loc(p),y)` 对应 `p.y` 的位置，`vy` 是该字段的当前值。r 只借走了 `p.x`，因此仍能经 p 独立访问 `p.y`。

**PCG 依据**　[change](../ullbc-pcg/tests/fixtures/projected_borrows.rs#L17) 的字段取址在 MIR 和 ULLBC 中都保留了 x 投影。`PreOperands` 的 Expand 将 p 拆成两个字段。`PostMain` 的 Borrow 以 p.x 为源，p.y 仍为 E。[测试直接检查了这两项](../ullbc-pcg/tests/pre_structure.rs#L280)。

**扩展**　[两个字段都借出，权限需要各减半吗？](ullbc-pcg-resource-examples.rs#L200) [disjoint](../ullbc-pcg/tests/fixtures/projected_borrows.rs#L23) 让两个引用分别指向 p.x 和 p.y。

~~~rust
let x = &mut p.x;
let y = &mut p.y;
//@ assert Own(i32, addr(x), vx, Full) ** Own(i32, addr(y), vy, Full)
*x = 3;
*y = 4;
p
~~~

`addr(x)` 与 `addr(y)` 指向互不重叠的字段，`vx`、`vy` 是各自的初值。每个字段各有完整的 `Own`。1.1 里的两份覆盖同一块存储，这里覆盖两块。

### 1.10 返回整个 p 时，怎样从字段恢复结构体

~~~rust
pub fn change(mut p: Pair) -> Pair {
    let r = &mut p.x;
    //@ assert Own(i32, field(loc(p),y), vy, Full)  // see 1.9
    *r = 7;
    //@ assert Own(Pair, loc(p), (vx_now, vy), Full)
    p
}
~~~

**`Own(Pair, a, (u, v), π)`** 沿用 1.2 的 `Own(T,p,v,π)`，这里 `T = Pair`。原文中的 `PairOwn` 是这个实例的简写。PCG 和 VST 都没有要求为每种结构体引入一个新谓词。

- `a` 是 Pair 所在的位置。
- `(u, v)` 是一对快照，u 对应字段 x，v 对应字段 y。
- `π` 是对整个 Pair 持有的权限份额。

**[本例](ullbc-pcg-resource-examples.rs#L69)**　返回 p 前，生成器把 1.9 保留的 y 字段资源和归还的 x 字段资源合并为 `Own(Pair, …)`。`vx_now = 7` 来自经 r 的写入，`vy` 保留了未被修改的 y 字段值。

**PCG 依据**　实跑 `change` 时，`bb0[2]` 的 `PreOperands` 执行 `Expand(p)`。`bb0[4]` 的 `PreOperands` 将两个字段收拢并要求 `p:E`。[回收顺序测试](../ullbc-pcg/tests/pre_structure.rs#L328) 在 `_0 = move p` 的 `PreOperands` 检查了 `Remove Deref → Remove Borrow → 恢复 p.x:E → Collapse(p)`。`Collapse` 确定重组位置，字段值来自写入和保留的快照。移动后不能继续把资源留给原位置 p。

**扩展**　[如果两个字段都改过，合回去用哪个值？](ullbc-pcg-resource-examples.rs#L200) 延续 1.9 的双字段借用，只看移动 p 前的整体资源。

~~~rust
let x = &mut p.x;
let y = &mut p.y;
*x = 3;
*y = 4;
//@ assert Own(Pair, loc(p), (3, 4), Full)
p
~~~

两条借用都结束后，按字段声明顺序把各自的最新值 3 和 4 放入 `Own(Pair, …)`。沿用借出前的 `vy` 会丢掉第二次写入。

### 1.11 分支可能借 x，也可能借 y，合流后怎样写

~~~rust
pub fn borrow_choice(mut p: Pair, left: bool) -> Pair {
    let r = if left { &mut p.x } else { &mut p.y };
    //@ assert if b then Own(i32,px,vx,Full) else Own(i32,py,vy,Full)
    *r = 7;
    p
}
~~~

**`if b then P else Q`** 表示按实际经过的分支选择资源。`b` 是做出分支选择时保存的条件，P 是条件为真时持有的资源，Q 是条件为假时持有的资源。

**[本例](ullbc-pcg-resource-examples.rs#L76)**　`b` 保存 left。`px` 和 `py` 分别是 `p.x`、`p.y` 的位置，`vx` 和 `vy` 是各自的当前值。若 left 为真，`addr(r) = px`，否则 `addr(r) = py`。断言中的位置经 `*r` 访问。此时不能绕过 r 直接写被借走的字段。未选中的资源另行保留。

**PCG 依据**　[borrow_choice](../ullbc-pcg/tests/fixtures/projected_borrows.rs#L50) 在 MIR / ULLBC 形成两个前驱。`entry.edge_conditions` 记录每条 Borrow 成立的路径。[测试](../ullbc-pcg/tests/pre_structure.rs#L357) 还检查了两条 Remove 的条件不同。生成器用同一条件选择访问对象和归还对象。

**扩展**　[有分支就必须保留条件断言吗？](ullbc-pcg-resource-examples.rs#L211) 两个分支对 y 的处理不同，却都借用 p.x。

~~~rust
let r = if left { p.y = 0; &mut p.x } else { &mut p.x };
//@ assert Own(i32, field(loc(p),x), vx, Full)
*r = 7;
p
~~~

两条路径对写入目标产生相同的 `Own`，位置、快照和份额都相同，可以合并成一条无条件断言。若还要描述 y 的值，仍需保留分支差异。

### 1.12 通过切片写入后，怎样恢复原数组

~~~rust
pub fn change_array(i: usize) -> [u8; 4] {
    let mut array = [0u8; 4];
    let original = &mut array;
    let slice: &mut [u8] = &mut *original;
    slice[i] = 7;
    //@ assert Arr(u8, loc(array), 4, vs_now, Full)
    array
}
~~~

**`Arr(T, a, n, vs, π)`** 描述整个数组的资源，包括每个元素的当前值。

- `T` 是单个元素的类型。
- `a` 是数组的起始位置。
- `n` 是元素个数。
- `vs` 是按下标排列的 n 个元素的值快照。
- `π` 是对数组持有的权限份额。

**[本例](ullbc-pcg-resource-examples.rs#L87)**　在 `i < 4` 的正常返回路径上，返回 array 前可重新组合四个 u8 元素。若 `i ≥ 4`，索引检查触发 panic，执行到不了这条断言。`vs_now` 是更新后的序列。例如 i 为 1 时，`vs_now = [0,7,0,0]`。

**PCG 依据**　[数组转切片测试](../ullbc-pcg/tests/pre_structure.rs#L2548) 检查了原数组与切片使用同一个动态下标。实跑 `bb0[7]` 建立可变借用时要求数组有 E。写入后 `bb2[1]` 恢复数组的 E，`bb2[2]` 执行 `_0 = copy array`，只要求 R。这里 `Full` 来自恢复的资源。返回操作本身只读，数组类型 `[u8; 4]` 实现了 `Copy`。

**扩展**　[切片从下标 1 开始，更新哪个元素？](ullbc-pcg-resource-examples.rs#L219) 把整个数组切片换成区间 `1..3`。

~~~rust
let mut array = [0u8; 4];
let slice = &mut array[1..3];
slice[0] = 7;
//@ assert Arr(u8, loc(array), 4, [0,7,0,0], Full)
array
~~~

`slice[0]` 对应 `array[1]`。重建 `Arr` 时，起点和长度仍取原数组的 `loc(array)` 和 4，只有快照的第二项变成 7。

### 1.13 函数返回引用时，调用者立即得到什么

~~~rust
//@ ensures R(i32, addr(result), Full)
pub fn return_arg(r: &mut i32) -> &mut i32 {
    *r = 7;
    r
}
~~~

**`R(T, p, π)`** 表示持有已初始化的目标资源，但不指定它的具体值。

- `T` 是目标类型，`p` 是目标位置，`π` 是持有的权限份额。
- 与 `Own(T, p, v, π)` 相比，R 把 v 隐藏起来。它仍保证存在一个可读的合法值。

`ensures` 说明函数正常返回时交给调用者什么。`result` 代表返回值。

**[本例](ullbc-pcg-resource-examples.rs#L92)**　`result` 是返回的可变引用，`addr(result)` 指向它所借用的整数。结合返回的有效可变引用，`R(i32, addr(result), Full)` 支持调用者读写该整数。即使函数体写入了 7，单靠这条资源契约也推不出返回时的值为 7。

**PCG 依据**　[return_arg](../ullbc-pcg/tests/fixtures/projected_borrows.rs#L69) 的返回图中有来自输入参数的 InitialBorrowFlow，也有指向返回位置 `_0` 的 Borrow。[对应测试](../ullbc-pcg/tests/pre_structure.rs#L428) 检查了这两条依赖。生成器沿返回投影找到目标，按返回类型选择 i32，隐藏当前快照。这里只展示输出目标一项。1.14 还依赖输入资源、引用地址关系以及归还凭证，不能从这条 `ensures` 单独推出。

**扩展**　[返回共享引用也交出完整权限吗？](ullbc-pcg-resource-examples.rs#L228) 这里调用者只交给函数半份，函数原样返回引用。`requires` 表示入口需要的资源。

~~~rust
//@ requires R(i32, addr(r), 1/2)
//@ ensures R(i32, addr(result), 1/2)
pub fn return_shared(r: &i32) -> &i32 {
    r
}
~~~

`R` 隐藏整数的值，仍保留传入的份额。函数体直接返回 r，因此入口的半份可用于满足后置条件。调用者若要利用地址相等，还需在契约中声明 `addr(result) = addr(r)`。单凭共享引用的类型无法推出具体分数。

### 1.14 返回引用结束后，凭什么收回原资源

~~~rust
pub fn call_two_phase(mut p: Pair) -> Pair {
    let r = return_arg(&mut p.x);
    // see 1.13 for R
    //@ assert R(i32, addr(r), Full) ** W(i32, addr(r), i32, field(loc(p),x))
    *r = 8;
    p
}
~~~

**`W(Tout, q, Tin, p)`** 是一份归还凭证。交回返回引用的目标资源后，可以消耗这份凭证，恢复调用前交出的输入资源。

- `Tout` 和 `q` 是将来要交回的目标类型和位置。
- `Tin` 和 `p` 是交回后能恢复的目标类型和位置。

这里带参数的 `W(…)` 表示凭证，PCG 图中单独的字母 W 表示可覆写能力。

**[本例](ullbc-pcg-resource-examples.rs#L102)**　用接收返回值的 `r` 替换 1.13 后置条件中的 `result`，就得到调用后的 `R`，可用于执行 `*r = 8;`。调用后需要同时持有 `R ** W`。前一项用于写入，后一项用于恢复 `p.x` 的资源。`W` 隐藏了归还值，仅凭这份契约不能推出返回的 `p.x = 8`。要保留这个值关系，见 3.6。

**PCG 依据**　[call_two_phase](../ullbc-pcg/tests/fixtures/projected_borrows.rs#L96) 中，`bb0[6]` 的 `PostMain` 添加 `CallAbstraction`，从实参临时变量 `_3` 的历史投影指向接收返回值的 `r`。沿两次借用回溯才得到 `p.x`。`bb2[3]` 在移动 p 前解除这条依赖。[调用分析](../ullbc-pcg/src/transfer/calls.rs#L100) 用签名和区域关系构造 CallAbstraction。生成器据此选择输入输出资源、确定归还方向。所提编码要求被调函数先证明凭证并通过后置条件交付。调用正常返回时登记它，在对应依赖解除且目标资源可用时使用它。增加或移除一条图边本身不会证明逻辑蕴含。

**扩展**　[如果传入整个 Pair，只返回其中一个字段呢？](ullbc-pcg-resource-examples.rs#L235) 这次 `project_x` 接收 `&mut Pair`，调用者拿到 `&mut i32`。这里只标归还凭证。

~~~rust
pub fn project_x(p: &mut Pair) -> &mut i32 {
    &mut p.x
}

pub fn call_project(mut p: Pair) -> Pair {
    let r = project_x(&mut p);
    //@ assert W(i32, addr(r), Pair, loc(p))
    *r = 8;
    p
}
~~~

交回的是 `addr(r)` 上的 i32，恢复的是 `loc(p)` 上的整个 Pair。`W` 的两个类型参数因此不同。被调函数还要证明可以把未借出的 y 与交回的 x 重新组合。

### 1.15 循环头没有借用边，为什么仍要保留资源

~~~rust
pub fn loop_fields(mut p: Pair, mut n: u32) -> Pair {
    //@ invariant R(i32, field(loc(p),x), Full) ** Read(i32, field(loc(p),y), vy, πy)
    while n != 0 {
        let r = &mut p.x;
        //@ assert Read(i32, field(loc(p),y), vy, πy)  // see 1.6
        *r = p.y;
        n -= 1;
    }
    p
}
~~~

**`invariant P`** 表示每次到达指定循环位置都要能建立资源断言 P。这里选在循环头，因此第一次进入和每次沿回边返回都要检查它。

**[本例](ullbc-pcg-resource-examples.rs#L109)**　循环头要能独占写 x、读取 y。`R` 隐藏每轮可能变化的 x 值，`Read` 记录 y 的值 `vy` 和读份额 `πy`。循环没有修改 y。此处只列循环体用到的资源，退出重组时还要保留剩余份额及布局资源。

**PCG 依据**　[loop_fields](../ullbc-pcg/tests/fixtures/projected_borrows.rs#L56) 的 [测试](../ullbc-pcg/tests/pre_structure.rs#L438) 检查到循环头借用边为空。实跑中 `bb0 → bb1` 执行 `Expand(p)`，`bb1` 入口仍是 `p.x:E` 和 `p.y:R`。`bb2[2]` 借出 x 后，y 仍是 R。到退出路径 `bb3[0]` 才由 `RestoreUnblocked` 把 y 恢复到 E，再 `Collapse(p)`。这个动作不能凭空产生缺少的份额。

**扩展**　[若把借用移到循环外，循环头还持有整个 Pair 吗？](ullbc-pcg-resource-examples.rs#L247) 让 r 跨过循环头，每轮只用它写入 x。

~~~rust
let r = &mut p.x;
//@ invariant R(i32, addr(r), Full)
while n != 0 {
    *r = 7;
    n -= 1;
}
p
~~~

实跑循环头 `bb1` 同时保留 `Borrow` 和 `Deref`，`*r:E`。候选不变式沿 `addr(r)` 保留目标资源。第一次进入时整数可以是初值，回边上可能是 7，因此用 `R` 隐藏具体值。未触及的 y 保留在循环外。

## 2. 从 PCG 记录选出资源谓词

以 1.9 的 `p.y` 为例，需要把同一条 ULLBC 操作的多个阶段与类型声明、已有的逻辑状态对齐。

| 读取的记录 | 本例看到的内容 | 对断言的贡献 |
|---|---|---|
| `PreOperands` 的 `Action::Expand` 和 [FieldInfo](../ullbc-pcg/src/results.rs#L241) | p 展开为 x、y，y 的父位置为 p | 选中 `field(loc(p),y)`，从 ULLBC 类型声明取 i32 |
| `Edge::Borrow` | 被借出的源是 p.x | p.y 保留在原路径上 |
| `Graph.capabilities` 和初始化信息 | p.y 已初始化，仍具有 E | 可以沿这条路径使用 **`Own`** |
| 入口的 `Own(Pair, …)` 和字段分解引理 | y 未被这次借用或写入改变 | 从原有资源取得 `vy` 和 `Full` |
| `PhaseResult.after` | 当前为建立借用后的 PostMain | 把 **`Own(i32,field(loc(p),y),vy,Full)`** 放在建立借用后 |

同样的方法可以归纳到其他例子。

| PCG 触发条件 | LLBC 要检查或恢复的资源 | 回看 |
|---|---|---|
| 已分配，准备写入，只有 W 的要求 | **`Storage`**，不据此断定旧值未初始化 | 1.1 |
| 已初始化、E、路径可用 | **`Own`**，沿用当前目标的快照及权限 | 1.2、1.4、1.5 |
| 初始化引用槽并加入 Borrow | **`Ref`**，建立引用版本与目标的绑定 | 1.3 |
| 共享借用或共享引用流动 | **`Read`**，分配相容的可读份额 | 1.6 |
| 移动引用或重借用 | **`Own`** 的获准访问路径发生变化，保留不同的恢复关系 | 1.7、1.8 |
| 展开、收拢结构体或索引投影 | 字段 **`Own`**、**`Own(Pair, …)`**、**`Arr`** | 1.9、1.10、1.12 |
| 多条边有不同 guard | **`if b then P else Q`** | 1.11 |
| 入口或返回投影只要求已初始化资源 | **`R`**，将具体快照存在量化 | 1.13 |
| 输入资源依赖返回借用结束 | **`W`**，提出恢复义务，调用者从契约接收凭证 | 1.14 |
| 循环入口和各前驱需要统一资源 | 以 **`R`** 或分解后的资源作为候选不变式 | 1.15 |

[`ValueSnapshot`](../ullbc-pcg/src/graph.rs#L122) 标识某个阶段前、合流前或块结束后的历史版本。`v`、`v_now` 和 `vy` 是该版本对应的逻辑值，需要从初始状态和赋值推导。图中的 [`Future` 投影标签](../ullbc-pcg/src/graph.rs#L149) 和 [`Future` 流动边](../ullbc-pcg/src/transfer/calls.rs#L30) 记录依赖。重定向边也会先删后加，不能把每次 `RemoveEdge` 都解释成借用结束或 prophecy 求值。

**生成一条检查，不等于已经证明这条检查。** PCG 决定何处需要什么访问能力。检查必须由入口、分配、赋值或先前持有的资源支持。图本身不给出具体数值，也不能无条件创建一份 Full。

实现时可读取 [FunctionAnalysis](../ullbc-pcg/src/lib.rs#L91) 中的 [Graph](../ullbc-pcg/src/graph.rs#L595) 和 [分阶段动作](../ullbc-pcg/src/results.rs#L143)。在控制流重构前绑定位置，保留阶段、动作序号、历史版本与前驱条件。读取 [AppliedAction](../ullbc-pcg/src/results.rs#L127) 时，先处理无条件的 `before_action` 和 `destination_initialization`，再按 `condition` 决定当前动作是否适用。输出到 LLBC 时还需记录重构前后的位置对应。一个 LLBC 语句可能合并多个 ULLBC 操作，不能沿用数字下标直接定位。没有访问权限时，先查借用依赖和恢复动作。没有新的资源来源就不能生成可读写权限。

## 3. LLBC 规约语言与资源谓词

### 3.1 完整 BNF

这里定义附在 LLBC 上的规约。函数签名、类型声明、语句和局部变量表沿用 LLBC。下列文法覆盖本文提出的规约层，仓库现有的 [Rust 宏文法](../docs/specification-reference/src/zh/grammar.md) 是另一套输入语法。

**资源谓词入口为 `<resource>`**。**`Storage`、`Own`、`Ref`、`Read`、`Arr`、`R`、`W`、`W_val`** 描述程序持有或交还的资源。**`Rest`、`RestArray`** 保留分解时剩余的布局资源。`Pair` 只是 `Own` 的类型实参。

`<spec>` 是起始符号。双引号内为终结符，`ε` 为空串。`IDENT` 是 Unicode 标识符，可含下划线和后续数字，排除下列保留字。`NAT` 是非空十进制数字串。词法采用最长匹配，忽略空白和 `//` 行注释。第 1 节的 `//@` 是展示标记，先移除前缀并合并续行，再按所在函数、语句或循环补入位置和分号。

~~~bnf
<spec> ::= <decl> | <decl> <spec>
<decl> ::= <function> | <type-invariant> | <predicate>
<function> ::= "spec" <name> "{" <clauses> "}"
<clauses> ::= <clause> | <clause> <clauses>
<clause> ::= "ghost" <id> ":" <sort> ";"
           | "requires" <assertion> ";"
           | "ensures" <assertion> ";"
           | "modifies" "(" <args-opt> ")" ";"
           | "at" <point> <statement> ";"
           | "loop" <nat> "invariant" <assertion> ";"
           | "loop" <nat> "decreases" <expr> ";"
<point> ::= "before" <nat> | "after" <nat> | "edge" <nat> "->" <nat>
<statement> ::= "assert" <assertion> | "assume" <pure>
              | "snapshot" <id> "=" <expr> | "proof" <step>
<step> ::= "fold" <resource> | "unfold" <resource>
         | "package" <assertion> | "apply" <assertion>
<type-invariant> ::= "invariant" <ty> "(" <id> ")" "=" <pure> ";"
<predicate> ::= "predicate" <name> "(" <params> ")" "=" <assertion> ";"
<params> ::= <param> | <param> "," <params>
<param> ::= <id> ":" <sort>

<assertion> ::= <wand> | "if" <pure> "then" <assertion> "else" <assertion>
              | <quantifier> <param> "," <assertion>
<quantifier> ::= "EX" | "ALL"
<wand> ::= <sep> | <sep> "-*" <assertion>
<sep> ::= <atom> | <atom> "**" <sep>
<atom> ::= "emp" | "!!" "(" <pure> ")" | <resource> | "(" <assertion> ")"

<resource> ::= "Storage" "(" <ty> "," <addr> "," <share> ")"
             | "Own" "(" <ty> "," <addr> "," <value> "," <share> ")"
             | "Ref" "(" <kind> "," <ty> "," <addr> "," <addr> "," <meta> ")"
             | "Read" "(" <ty> "," <addr> "," <value> "," <share> ")"
             | "Arr" "(" <ty> "," <addr> "," <expr> "," <value> "," <share> ")"
             | "R" "(" <ty> "," <addr> "," <share> ")"
             | "W" "(" <ty> "," <addr> "," <ty> "," <addr> ")"
             | "W_val" "(" <ty> "," <addr> "," <ty> "," <addr> "," <restore> ")"
             | "Rest" "(" <ty> "," <addr> "," <share> ")"
             | "RestArray" "(" <ty> "," <addr> "," <expr> "," <share> ")"
             | <name> "(" <args> ")"
<kind> ::= "mut" | "shared"
<addr> ::= <expr>
<share> ::= <expr>
<value> ::= <expr>
<meta> ::= <expr>
<restore> ::= <name> | "fun" <param> "=>" <expr>

<pure> ::= <expr> | <expr> <cmp> <expr> | "not" "(" <pure> ")"
         | "(" <pure> <logic> <pure> ")" | <quantifier> <param> "," <pure>
<cmp> ::= "=" | "!=" | "<" | "<=" | ">" | ">="
<logic> ::= "and" | "or" | "==>"
<expr> ::= <term> | <expr> "+" <term> | <expr> "-" <term>
<term> ::= <factor> | <term> "*" <factor> | <term> "/" <factor> | <term> "%" <factor>
<factor> ::= <nat> | "true" | "false" | "unit" | "Full" | "result" | <name>
           | "-" <factor> | "(" <expr> ")" | "(" <expr> "," <args> ")"
           | "[" <args-opt> "]" | <name> "(" <args-opt> ")"
           | "old" "(" <expr> ")" | "loc" "(" <place> ")" | "addr" "(" <place> ")"
           | "field" "(" <addr> "," <id> ")" | "index" "(" <addr> "," <expr> ")"
           | "value" "(" <place> ")" | "len" "(" <expr> ")"
<place> ::= "*" <place> | <path>
<path> ::= <id> | "result" | "(" <place> ")" | <path> "." <id> | <path> "[" <expr> "]"
<args-opt> ::= ε | <args>
<args> ::= <expr> | <expr> "," <args>
<sort> ::= "Bool" | "Int" | "Addr" | "Share" | "Snap" "(" <ty> ")" | "Meta" "(" <ty> ")"
<ty> ::= <name> | "&" <ty> | "&" "mut" <ty> | "[" <ty> "]"
       | "[" <ty> ";" <nat> "]" | "(" <ty> "," <types> ")"
<types> ::= <ty> | <ty> "," <types>
<name> ::= <id> | <id> "::" <name>
<id> ::= IDENT
<nat> ::= NAT
~~~

**类型与作用域**

- **`<expr>`** 由 LLBC 类型表和逻辑变量环境检查。`<addr>` 取 `Addr`，`<share>` 取 `Share`，`<value>` 取相应的 `Snap(T)`，`<meta>` 取 `Meta(T)`。`Arr` 的值为 n 个元素的快照序列。`1/2` 在份额上下文中是精确的有理数。数组长度与下标取非负整数。恢复函数可以是已声明的逻辑函数 F，也可以写成 `fun v : Snap(Tout) => e`，其中 e 的类型须为 `Snap(Tin)`。
- **`<pure>`** 的单个表达式须为布尔值。`!!(b)` 表示不占用资源的纯条件，`emp` 表示空资源。`**` 比 `-*` 结合得更紧。`EX`、`ALL` 分别表示存在量化和全称量化，约束其后完整的断言或纯条件。下文数学写法 `∀` 对应 `ALL`。
- **`ghost`** 声明契约逻辑参数，`snapshot` 在指定位置绑定一次值，仅在该位置支配的后续路径使用。`old(e)` 取函数入口时的值，`result` 仅用于正常返回的后置条件。`value(p)` 必须有读取依据。`loc(p)` 取槽位置，`addr(p)` 取槽中引用的目标。函数和类型名由 LLBC 解析，用户定义的谓词由 `predicate` 声明，参数按声明检查。
- **`requires` 和 `ensures`** 描述入口与正常返回。相同位置的多条资源要求按 `**` 组合。`modifies` 限制对调用者可见的写入位置，省略时不额外限制写集，`modifies()` 表示没有此类写入。类型不变式的形参绑定该类型的快照。这里的契约只描述正常返回，越界、溢出和异常路径必须另行检查。
- **`at` 和 `loop`** 使用本次 LLBC 函数内的语句 ID。`edge i -> j` 表示从语句 i 到 j 的控制流转移。循环不变式在初次进入和每次回边上证明，`decreases` 给出非负且严格递减的整数度量。`assert` 是证明义务，`assume` 仅引入显式假设。`proof` 给出折叠、展开、打包和应用的提示，每一步仍要证明相应蕴含。

### 3.2 完整示例 · `change` 的规约与 LLBC 位置

下面的语句 ID 取自本次 PCG 驱动导出的 `change/case.llbc`。`_1` 为按值传入的 p，`_2` 为局部引用 r，`_0` 为返回槽。`vx`、`vy` 保存入口字段值。`modifies()` 允许改写已转移给函数的局部副本。这里假定按值传参和返回槽按 LLBC 局部存储建模。

~~~text
spec change {
    ghost vx : Snap(i32);
    ghost vy : Snap(i32);
    requires Own(Pair, loc(_1), (vx, vy), Full);
    modifies();
    ensures Own(Pair, loc(result), (7, vy), Full);

    at after 0 assert Storage(Pair, loc(_0), Full);
    at after 1 assert Storage(&mut i32, loc(_2), Full);
    at before 2 proof unfold Own(Pair, loc(_1), (vx, vy), Full);
    at after 2 assert Ref(mut, i32, loc(_2), field(loc(_1),x), unit)
                   ** Own(i32, field(loc(_1),y), vy, Full);
    at before 3 assert Own(i32, addr(_2), vx, Full);
    at after 3 assert Own(i32, addr(_2), 7, Full);
    at before 4 proof fold Own(Pair, loc(_1), (7, vy), Full);
    at before 4 assert Own(Pair, loc(_1), (7, vy), Full);
    at after 4 assert Own(Pair, loc(_0), (7, vy), Full);
}
~~~

| LLBC 语句 | 对应的资源变化 |
|---|---|
| 0、1 · `StorageLive(_0)`、`StorageLive(_2)` | 出现两个独立的 **`Storage`**，暂不承诺内容可读 |
| 2 · `_2 = &mut _1.x` | 分解 **`Own(Pair, …)`**，初始化 **`Ref`**，保留 y 的 **`Own`** |
| 3 · `*_2 = 7` | 经引用使用 x 的 **`Own`**，快照由 vx 更新为 7 |
| 4 · `_0 = move _1` | 先解除借用，恢复 x，重组 **`Own(Pair, …)`**。移动把值转到返回槽，原槽不再持有该值 |
| 5、6、7 · `StorageDead(_2)`、`StorageDead(_1)`、`Return` | 回收局部槽，按正常返回契约交付 **`Own(Pair, loc(result), (7, vy), Full)`** |

`before` 的检查放在该语句执行前的相关准备动作之后，具体插入点还需保存 ULLBC 的阶段和动作序号。例如 3 在取得解引用目标后、降为 W 前检查，4 在恢复字段后重组。同一位置按书写顺序执行提示和检查，前后两次 `assert` 不会复制资源。

### 3.3 资源组合规则

以下规则适用于示例中大小非零、无内部可变性的普通类型。

本文用分数表示份额，`Full = 1`，`0 < π ≤ 1`。对同一块存储，若 `a + b ≤ 1` 且两份均为正，允许按下式拆分和合并。`⊣⊢` 表示两个方向都需要证明。

~~~text
Storage(T,p,a+b) ⊣⊢ Storage(T,p,a) ** Storage(T,p,b)
~~~

写入需要持有完整份额、具有获准的写入路径，并满足 Rust 的绑定与借用限制。共享路径即使独占全部读份额，也不能据此写入。仅凭 `Storage` 不能读取值。若要合并 `Own` 或 `Read` 的份额，必须证明它们指向同一对象且快照一致。共享借用仍然活跃时，合并份额不能解除只读限制。后端需要用各自的权限模型证明这些规则。

| 写法 | 资源语义 |
|---|---|
| **`P ** Q`** | 把当前资源分成相容的两部分，分别满足 P 和 Q。相同地址的读份额可以相容，两份完整写权限不能重叠 |
| **`P -* Q`** | 持有这份凭证时，对任何能与它组合并满足 P 的资源，都能合并得到 Q。应用时用凭证与所交回的 P 换取 Q。能否复制凭证需要另行证明 |
| **`EX v : Snap(T), P(v)`** | 存在一个相应类型的快照 v，当前资源满足 P(v)。隐藏 v 的具体取值，保留资源 |
| **`if b then P else Q`** | 按保存的分支条件 b 选择 P 或 Q，只要求当前路径对应的资源 |

### 3.4 标量、引用和共享资源

| 资源谓词 | 定义 | 首次示例 |
|---|---|---|
| **`Storage(T,p,π)`** | 持有覆盖 p 处一个 T 的存储份额 π，存储仍有效且符合该类型的布局要求。没有旧值可读的承诺。本文模型写入要求 π = Full | 1.1 |
| **`Own(T,p,v,π)`** | 持有同一存储的可读份额 π，对象已初始化，类型表示合法，当前快照为 v。对复合类型还包括其定义要求的子资源。不能与同一份 Storage 重复计数 | 1.2 |
| **`Ref(k,T,s,p,m)`** | 持有槽 s 的引用值表示。k 为 mut 或 shared，目标类型是 T，槽内地址为 p，元数据为 m。此处默认完整槽权限。它不包含 p 上的目标资源 | 1.3 |
| **`Read(T,p,v,π)`** | 对可读份额 π 使用 `Own(T,p,v,π)` 的只读接口。在该借用存续期间只允许读取。若两个份额共享同一对象，快照必须一致，合并份额不得超过原有权限 | 1.6 |
| **`R(T,p,π)`** | `EX v:Snap(T), Own(T,p,v,π)`。只隐藏当前值，原有类型、位置和权限均保留。与 PCG 的只读能力 R 分开理解 | 1.13 |

**`Storage` 与 `R` 的区别**可以用一个问题判断。现在能否读取一个合法的 T 值？持有 Storage 时还需补充初始化和读取依据。持有 R 时已经知道有一个合法值，只是尚未指定它是多少。

### 3.5 结构体与数组

对 1.9 和 1.10 的 `Pair`，`Own` 的值参数是结构体快照 `(u,v)`。以下引理表达整体与字段的双向转换。

~~~text
Own(Pair, a,(u,v),π)
  ⊣⊢ Own(i32,field(a,x),u,π)
   ** Own(i32,field(a,y),v,π)
   ** Rest(Pair,a,π)
~~~

`Rest` 收纳字段未覆盖的布局资源，例如填充字节。实现可以用整体与字段的分解引理隐式保存它。展开后不能同时保留完整的整体权限。

假设 C 翻译把 Pair 表示为两个有符号 32 位字段组成的 `struct pair`，`t_pair = Tstruct _pair noattr`，`p` 表示其 C 基址。用 `ix` 和 `iy` 表示已编码的 CompCert 整数值，整体和字段可分别写成以下 [VST 断言](https://github.com/PrincetonUniversity/VST/blob/master/floyd/field_at.v#L118-L129)。

~~~coq
data_at sh t_pair (ix, iy) p

field_at sh t_pair [StructField _x] ix p *
field_at sh t_pair [StructField _y] iy p
~~~

这里的 `*` 是 VST 的分离合取，对应本文的 `**`。`field_at` 的最后一个参数仍为结构体基址。字段路径决定偏移。具体分解必须按目标 C 布局证明，若有填充还要保留相应资源。Prusti 可按具体类型生成谓词，例如已有 Viper 输出中的 [Point 谓词](evidence/pcg-encoding-20261125/reborrow/log/viper_program/program-check.vpr.html#L734) 及其 [unfold](evidence/pcg-encoding-20261125/reborrow/log/viper_program/program-check.vpr.html#L1562) 和 [fold](evidence/pcg-encoding-20261125/reborrow/log/viper_program/program-check.vpr.html#L1663)。这份输出使用另一个示例 `Point`。

**`Arr(T,a,n,vs,π)`** 是长度为 n、快照序列为 vs 的数组资源。要求 vs 的长度为 n，并按数组布局把存储分成 n 份元素资源及必要的剩余布局资源。

~~~text
Arr(T,a,n,vs,π)
  ⊣⊢ (∗ i∈[0,n), Own(T,index(a,i),vs[i],π)) ** RestArray(T,a,n,π)
~~~

`∗` 表示有限次分离合取。打开第 i 项时，持有该项和其余部分。重组时用该项的最新快照更新 vs。1.12 中原数组和切片指向同一组元素。

### 3.6 跨函数归还凭证

对单输入、单输出的独占资源依赖，**`W`** 用分离蕴含定义。

~~~text
W(Tout,q,Tin,p) ≜ R(Tout,q,Full) -* R(Tin,p,Full)
~~~

在 1.14 中，返回目标是 `addr(r)`，输入目标是 Rust 变量 p 的字段 `field(loc(p),x)`。先交回 q 的资源，才能用该凭证恢复输入字段的资源。若某次调用有多个可能来源，必须遵循 `CallAbstraction.from/to` 的实际分组，不能按每个可能来源各生成一张独立凭证。[双输入单输出的测试](../ullbc-pcg/tests/pre_structure.rs#L846) 检查了两个输入属于同一条边。

**1.13 与 1.14 的合并契约**　用 `old(addr(r))` 固定入口时 r 指向的位置。只写目标资源时，`return_arg` 至少需要证明下面的交接。

~~~text
requires R(i32, addr(r), Full);
ensures  R(i32, addr(result), Full) ** W(i32, addr(result), i32, old(addr(r)));
~~~

`R` 隐藏快照，因此应用此 `W` 只能得出 `R(i32,old(addr(r)),Full)`。若另有 `addr(result) = old(addr(r))` 的证明，可以直接沿地址相等保留写入值。函数体中的 `*r = 7` 和调用者的 `*r = 8` 属于两个程序点。

**需要证明归还后的值时**，对这些可直接重组的例子，可以用更强的契约替换上述 `W`。令 `F` 把交还时的目标快照转换为恢复后的输入快照。`∀ v` 表示被调函数必须对调用者可能交还的每个合法值 v 都证明这条规则。

~~~text
W_val(Tout,q,Tin,p,F) ≜
    ALL v : Snap(Tout), Own(Tout,q,v,Full) -* Own(Tin,p,F(v),Full)
~~~

- `return_arg` 使用 `F(v) = v`。交还 8 后恢复输入位置上的 8。
- `project_x` 使用 `F(v) = (v,y₀)`，其中 `y₀` 从调用前的 `Own(Pair, …)` 取得。证明凭证时要保留 y 字段和剩余布局资源，交还 8 后才能重建 `Own(Pair, loc(p),(8,y₀),Full)`。

`W_val` 与 `W` 是两种契约强度，同一份剩余资源不能打包两次。字段路径可以帮助选择 F，但 `CallAbstraction` 本身不能证明 y 保持不变。此处 v 在应用时取实际交回的值，无需提前引入 prophecy。更一般的多目标调用还需要联合描述输入和输出。

### 3.7 这些资源在三个后端中的对应

| LLBC 资源 | Prusti / Viper | VST / Rocq | Frama-C / ACSL 可表达的部分 |
|---|---|---|---|
| **`Storage`** | 覆写前的存储处理，具体编码可能先交出旧值谓词 | `data_at_ sh t p`，写入需可写份额 | 完整份额时用 `\valid(p)` 表达可写访问条件，不能据此表达分数份额 |
| **`Own`** | `acc(p_T(p),π)` 配合快照，泛型目标使用 `p_Param` | 普通对象用 `data_at sh t (enc v) p` | 可写标量用 `\valid(p) && \initialized(p) && *p == v` |
| **`Ref`** | 可变引用谓词包含地址与元数据。共享引用谓词还可能包含目标读权限 | 若引用占内存，用指针的 `data_at`。临时指针可用 `LOCAL(temp _r p)` | `r == p`，必要时另描述槽的存储 |
| **`Read`** | `acc(p_Param(p,T),read())` 加快照 | 可读 share 的 `data_at`，另约束写入 | `\valid_read(p) && \initialized(p) && *p == v` |
| **`Own(Pair, …)`** | 结构体谓词及 `unfold / fold` | `data_at` 和各 `field_at` 的分解重组 | 按字段描述可访问范围、值与写集 |
| **`Arr`** | 数组、下标及剩余元素资源 | `data_at sh (tarray t n) (map enc vs) a` | 数组区间的有效性、初始化和元素约束 |
| **`R`** | 只要求目标谓词权限，不固定快照值 | `EX v, Own_T sh p v` | 有效且已初始化，隐藏具体值 |
| **`W`** | `--*`，被调用者 package，调用者 apply | `P -* Q` 及对应的蕴含证明 | 可以表达归还前后的可观察事实，普通 ACSL 没有直接对应的分离蕴含资源 |

`W_val` 需要额外的快照关系证明。[Viper 的 wand](https://viper.ethz.ch/tutorial/magic-wands.html) 可以配合值约束使用。VST 可尝试用 `ALL v, P v -* Q (F v)`。这些编码都需证明相应的打包、实例化和应用规则。

ACSL 一列描述可观察条件，单靠这些条件不能证明权限守恒。VST 一列要求 C 翻译先确定地址、类型和布局。`sh` 是 VST 的 share，不能直接把本文的 `1/2` 代入。需要证明所选份额可组合、可读或可写。`enc` 把合法的类型快照编码成对应的 C 值。`data_at_` 不承诺具体值，单凭它也不能断言对象尚未初始化。

**核对依据**　[Prusti 的整数和引用谓词](evidence/pcg-encoding-20261125/mutable/log/viper_program/program-check.vpr.html#L759) · [共享目标读权](evidence/pcg-encoding-20261125/shared/log/viper_program/program-check.vpr.html#L592) · [返回 wand](evidence/pcg-encoding-20261125/reborrow/log/viper_program/program-check.vpr.html#L1502) · [VST 的 data_at 和 field_at](https://github.com/PrincetonUniversity/VST/blob/master/floyd/field_at.v#L118-L129) · [ACSL 参考手册](https://www.frama-c.com/download/acsl.pdf)

本文依据 contract-rust `d03646f` 的 ULLBC 样本、PCG 源码和测试断言。数字坐标只适用于相应样本。`//@` 中的谓词尚未由仓库自动输出或由后端验证。

## 4. 逐例实跑与验证边界

本次使用 `d03646f` 与 `nightly-2026-06-01`。15 个原例和 15 个扩展有些共用同一个函数。1.1 单独测试拆分初始化，1.2 至 1.5 共用原始初始化写法，1.14 扩展分别分析 `project_x` 和调用者。共 26 个独立输入，见[按小节索引的结果](evidence/ullbc-pcg-spec-20261224.json)和[源码、运行脚本、MIR、PCG、LLBC、WhyML 与诊断](evidence/ullbc-pcg-spec-20261224.zip)。索引的 `+` 表示扩展。

| 检查 | 实际结果 |
|---|---|
| `rustc` 和运行断言 | 26 个输入均编译成功，运行结果符合预期。1.12 另测 `i = 4`，捕获预期的越界 panic |
| ULLBC-PCG 和 Charon | 26 个输入均产生 `viewer/pcg.json` 和结构化 `case.llbc`。用未改动的 PCG 单独构建并复跑，26 份 `pcg.json` 均与前次逐字节一致。另重放了 4 个冻结样本，`mutable_borrow` 的 12 项集成测试全部通过 |
| 原版 `cargo-verify` | [place.rs](../cargo-verify/src/llbc_to_whyml/ctx/place.rs#L119) 未覆盖 `ConstantIndex`，构建时报 `E0004` |
| 临时兼容构建 | 26 个输入均另行导出 `llbc/*.llbc`。21 个在 LLBC 转 WhyML 时停止，5 个生成 WhyML 后因找不到 `why3find` 停止 |
| 规约语法 | 用独立文法检查器解析了 46 条示例标注和 3.2 的完整规约。此项仅检查语法 |

临时构建只在副本中把 `ConstantIndex` 与 `Index`、`Subslice` 一起列入已由 [Charon 的索引转换](../charon/charon/src/transform/simplify_output/index_to_function_calls.rs#L31) 处理的分支。补丁见压缩包中的 `compat.patch`。该改动没有实现额外的验证规则。`cargo verify` 调用 Charon 时因缺少 Miri 回退到 rustc 默认 sysroot。PCG 与 `cargo verify` 是两次独立运行，后者没有读入 `pcg.json`。

| 验证器停止位置 | 数量 | 对应输入 |
|---|---:|---|
| [可变借用翻译尚未实现](../cargo-verify/src/llbc_to_whyml/ctx/rvalue.rs#L42) | 17 | 含 `change`、`reborrow`、`call_two_phase`、`loop_fields` 等，完整列表见索引的 `stop` 字段 |
| [内建索引函数翻译尚未实现](../cargo-verify/src/llbc_to_whyml/ctx/func_ref.rs#L40) | 1 | `change_array` |
| [类型声明不接受类型参数](../cargo-verify/src/llbc_to_whyml/ctx/type_decl.rs#L52) | 1 | `share_slot` |
| [函数声明不接受类型参数](../cargo-verify/src/llbc_to_whyml/ctx/decl.rs#L57) | 2 | `slice_length`、`subslice` |
| [调用 why3find](../cargo-verify/src/whyml_verify.rs#L27) 时缺少可执行文件 | 5 | `from_input`、`read_half`、`shared_aliases`、`three_reads`、`return_shared` |

压缩包中的 `run.py` 从配套源文件提取输入，`checks.rs` 保存运行检查，`test_bnf.py` 检查文法与示例。日志和导出文件中的本机路径已替换为占位符。

`rustc --emit=mir` 导出的 MIR 可能已消除部分重借用。1.1 至 1.8 中引用的 MIR 位置按对应 ULLBC 样本的 `mir_origin` 读取。新运行的 PCG 位于控制流重构前，位置与结构化 LLBC 的语句 ID 分开记录。示例中的 `//@` 仍为注释，**这些工具结果未证明资源断言**。
