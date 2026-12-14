{{#rule contract.statement}}

# 语句标注

语句标注描述函数体内某个位置的条件。

{{#syntax ContractStatement Lemma LemmaParameters Apply}}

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

{{#rule contract.statement.boundary}}

## 实现边界 <a id="contract.statement.boundary-title"></a>

- **前端 `rust-llbc`**：已支持断言和假设，保留条件、种类及所在位置。
- **后端 `llbc-why3`**：分别翻译为 WhyML `assert` 和 `assume`。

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
