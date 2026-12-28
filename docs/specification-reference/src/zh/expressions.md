{{#rule contract.expression}}

# 逻辑表达式

逻辑表达式构成契约、语句标注和类型不变式中的条件。它们使用 Rust 表达式，并扩展了量词、蕴含和旧状态标记。

{{#syntax Condition ConditionList Expr Arguments Field UnaryOp BinaryOp LogicFunction LetBinding}}

{{#rule contract.expression.intro}}

## 类型与值

`Condition` 必须具有 `bool` 类型。子表达式可以具有其他 Rust 类型：例如，在 `x + 1 <= limit` 中，加法产生数值，比较产生布尔值。当前没有独立的谓词类型，也不将整数隐式转换为布尔条件。

名称引用作用域内的绑定。字段访问、解引用、索引、函数调用和方法调用遵循 Rust 的类型与借用规则。圆括号用于分组，不改变表达式的值。

定宽整数表达式使用 Rust 整数类型，遵循其有限取值范围和算术检查。若需在规约中进行无界整数运算，`trust2_contract::Int`（在 `trust2_contract::prelude::*` 中重导出）提供由 Why3 `int` 支持的数学整数。规约接口尚未引入数学实数。访问集合元素的表达式同样必须满足索引边界要求；表达式出现在规约中不会免除这一要求。

## 数学整数（`Int`）

`Int` 表示仅用于规约的无界数学整数。可使用 `Int::from(x)` 将定宽 Rust 整数（`i8`..`i128` 与 `u8`..`u128`）显式转换为 `Int`，或使用 `Int::new(n)` 构造字面量；在值可证明处于目标范围内时，可通过 `to_i8`..`to_u128` 显式转换回定宽整数。

`Int` 支持 `+`、`-`、`*`、`/`、`%`、一元 `-`、`==`、`!=`、`<`、`<=`、`>`、`>=`、`abs`、`min`、`max`，并可用于 `forall!`、`exists!` 和 `each!` 量化。除法和取余向零截断，`Int` 上的算术运算不会溢出。

```rust,ignore
use trust2_contract::prelude::*;

#[precondition(Int::from(a) + Int::from(b) >= Int::from(i32::MIN))]
#[precondition(Int::from(a) + Int::from(b) <= Int::from(i32::MAX))]
#[postcondition(|r| Int::from(r) == Int::from(a) + Int::from(b))]
pub fn exact_add(a: i32, b: i32) -> i32 {
    a + b
}
```

普通构建会随规约一起擦除 `Int`；验证阶段会拒绝在可执行函数签名或函数体中使用 `Int`。

## 条件列表中的绑定

前置条件、后置条件和循环不变式的列表都可以写 `let name = expression;`。绑定是不可变的，作用域从下一项开始，到当前列表结束。初始化表达式可以引用此前已在作用域中的名字。同名绑定遮蔽前一个绑定。

列表按书写顺序求值。某项条件为假时，后续条件和绑定的初始化表达式都会短路。列表须以布尔条件结束。每个契约属性和循环不变式各有自己的作用域。

```rust,ignore
#[precondition(value <= 10; let next = value + 1; next <= 11;)]
#[postcondition(|result| let expected = value + 1; result == expected;)]
pub fn increment(value: u32) -> u32 {
    value + 1
}
```

## 运算符 <a id="operators"></a>

下表按优先级从高到低排列。一元运算符右结合，算术和位运算的二元运算符左结合。比较不能直接连写，应写成 `a < b && b < c`。

| 分组 | 运算符 |
| --- | --- |
| 访问与调用 | `e.field` `e[i]` `f(x)` `e.method(x)` |
| 一元运算 | `!` `-` `*` `&` `&mut` |
| 乘除与取余 | `*` `/` `%` |
| 加减 | `+` `-` |
| 移位 | `<<` `>>` |
| 按位与 | `&` |
| 按位异或 | `^` |
| 按位或 | `\|` |
| 比较 | `==` `!=` `<` `<=` `>` `>=` |
| 逻辑与 | `&&` |
| 逻辑或 | `\|\|` |

对布尔操作数，`!`、`&&` 和 `||` 分别表示否定、合取和析取。`&&` 和 `||` 短路求值，只有需要时才求值右操作数。单字符的位运算符不提供这种短路行为。

[量词](quantifiers.md)绑定某个 Rust 类型的值；[蕴含](implication.md)表达条件命题；[旧状态表达式](old.md)说明后置条件中可用的前状态标记。

{{#rule contract.expression.example}}

## 示例

```rust,ignore
use trust2_contract::prelude::*;

#[precondition(i < values.len() && values[i] > 0)]
pub fn positive_at(values: &[u8], i: usize) -> u8 {
    values[i]
}
```

该条件要求索引有效且对应元素为正。短路求值保证仅在索引合法时才求值第二个操作数。

前端已有切片长度、Vec 索引、字段比较和普通调用等表达式的提取用例；后端对这些表达式的支持仍有差异，见下文。

条件也可以使用 Rust 表达式块、局部绑定、类型转换和分支。例如，下面的前置条件能够提取：

```rust,ignore
#[precondition({
    let y = x as u32;
    if flag { y > 0 } else { y == 0 }
})]
pub fn selected(x: u8, flag: bool) -> u8 {
    x
}
```

枚举条件可以使用 `match`，见[类型不变式中的示例](invariants.md#r-contract.invariant.example)。普通函数调用也能进入规约，例如 `#[precondition(positive(x))]`，其中 `positive` 是返回 `bool` 的 Rust 函数。这些表达式能提取，不表示其所有操作都已接入后端验证。

{{#rule contract.expression.boundary}}

## 实现边界 <a id="contract.expression.boundary-title"></a>

- **前端 `rust-llbc`**：已能提取基本运算、字段访问、切片访问、普通调用，以及条件中的 `if`、`match` 和类型转换。
- **后端 `llbc-why3`**：已支持基础标量表达式；切片、索引、`usize`、部分枚举与 trait 操作仍有缺口。

### 尚待补齐

**切片条件（后端）。** 上例的 `i < values.len() && values[i] > 0` 可以提取，但验证还需要切片、长度、下标类型和索引操作的翻译，以便表达“索引有效且元素为正”。

**规约中的函数调用（前后端，规则待明确）。** `#[precondition(positive(x))]` 这类普通调用可以进入 LLBC。当前前端也会接受调用一个修改全局状态、再返回 `bool` 的函数；`Fn + Copy` 约束本身并不排除这种副作用。哪些函数可以用于规约、如何约束其副作用，需要先明确，再由前端检查和后端逻辑表示共同落实。普通调用能够提取，还不足以保证它可作为逻辑条件完成验证。

## 逻辑函数

`#[logic]` 将一个 Rust 函数的定义用于规约。验证器证明返回值等于定义中的表达式，调用处可以使用这个等式。普通构建保留原函数。

```rust,ignore
use trust2_contract::prelude::*;

#[logic]
pub fn larger(a: i32, b: i32) -> i32 {
    if a > b { a } else { b }
}

#[postcondition(|r| r == larger(x, y))]
pub fn choose(x: i32, y: i32) -> i32 {
    if x < y { y } else { x }
}
```

参数和返回值可以是定宽整数、`bool` 或 `char`。函数体只包含一个由参数、字面量、比较、布尔运算、加减乘和 `if/else` 组成的表达式。禁止写入、读取外部状态和调用其他函数。整数运算仍需证明不会溢出。
