{{#rule contract.statement}}

# 语句标注

语句标注描述函数体内某个位置的条件。

{{#syntax ContractStatement SplitCase LoopInvariant Lemma LemmaParameters Apply Instantiation}}

{{#rule contract.statement.intro}}

## 语义

[断言](assertions.md)声明需要在当前位置建立的条件。[假设](assumptions.md)提供从当前位置继续推理时采用的条件。二者都可以引用作用域内的变量，并描述标注处的状态。

{{#rule contract.statement.example}}

## 示例

```rust,ignore
use trust2_contract::prelude::*;

pub fn check(x: u8) {
    contract_assume!(x < 16);
    contract_assert!(x <= 15);
}
```

断言可以由前面的假设推出。这不证明每次调用 `check` 时都有 `x < 16`。


## 量词实例化

`instantiate!(|i: T| P; value);` 要求在标注处证明谓词 `P` 在 `value` 处的实例。标注显式给出谓词和一个带类型的绑定。实参按绑定类型检查，谓词须为布尔表达式。绑定的作用域为谓词，实参按外层作用域解析。

宏将实参绑定到局部变量，再用 `contract_assert!` 建立这一实例。证明可以利用当前位置已有的全称条件和其他事实。证明通过后，后续规约可使用这一实例。普通构建会擦除标注。

```rust,ignore
use trust2_contract::prelude::*;

#[precondition(forall!(|i: i32| i != x || i >= 0))]
#[postcondition(|r| r >= 0)]
pub fn nonnegative(x: i32) -> i32 {
    instantiate!(|i: i32| i != x || i >= 0; x);
    x
}
```

## 循环不变式

```rust,ignore
use trust2_contract::prelude::*;

#[precondition(n <= 10)]
pub fn count(n: u32) -> u32 {
    let mut i = 0;
    loop_invariant! {
        [i <= n; i <= 10;]
        while i < n {
            i += 1;
        }
    }
    i
}
```

`loop_invariant!` 包裹一个 `loop` 或具有布尔守卫的 `while`，分号列表引用循环头已在作用域中的变量。条件按顺序以 `&&` 连接，末尾分号可省略。`while` 的不变式位于守卫求值之前，包括第一次检查守卫和 `continue` 返回之后。嵌套循环分别标注。

Charon 在 LLBC 保留循环头规约及其捕获。没有回边的循环保留入口断言。生成的 WhyML 循环携带 `invariant`，循环终止性需要单独的测度。

## 分类证明

`split_case!(P);` 标记一个证明分支点，Why3 可以在该位置按 `P` 与 `!P` 两种情况拆分后续证明。布尔条件可以引用标注处可见的变量。后续证明须覆盖两种情况。普通 Rust 构建会擦除该标注。

```rust,ignore
use trust2_contract::prelude::*;

#[postcondition(|result| result == 0 || result == x)]
pub fn zero_or_input(x: i32, keep: bool) -> i32 {
    let retain = x >= 0 && keep;
    split_case!(retain);
    if retain { x } else { 0 }
}
```

{{#rule contract.statement.boundary}}

## 实现边界 <a id="contract.statement.boundary-title"></a>

- **前端 `rust-llbc`**：保留断言、假设和分类提示的条件、种类及所在位置。
- **后端 `llbc-why3`**：断言和假设分别翻译为 WhyML `assert` 和 `assume`。分类提示生成两个带守卫的证明分支。

具体用法与限制见[断言](assertions.md)和[假设](assumptions.md)。

## 引理和应用

`lemma!` 声明一个引理。即使没有调用，验证器也会证明前提可以推出结论。`apply!` 在当前位置证明前提，随后可以使用结论。

```rust,ignore
use trust2_contract::prelude::*;

lemma! {
    transitive(a: i32, b: i32, c: i32)
    requires a <= b && b <= c;
    ensures a <= c;
}

#[precondition(x <= y && y <= z)]
pub fn upper_bound(x: i32, y: i32, z: i32) -> i32 {
    apply!(transitive(x, y, z));
    contract_assert!(x <= z);
    z
}
```

每个引理写一条 `requires` 和一条 `ensures`。参数类型为定宽整数、`bool` 或 `char`，实参为变量名或字面量。普通构建移除引理和应用。
