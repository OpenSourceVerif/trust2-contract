{{#rule contract.function}}

# 函数契约

函数契约规定调用函数时需要满足的条件，以及函数正常返回时保证的条件。

{{#syntax FunctionContract Trusted ExternalSpec SpecParameters}}

{{#rule contract.function.intro}}

## 语义

<a id="grammar-Precondition"></a>[前置条件](preconditions.md)描述调用者的义务，也是验证函数体时采用的假设。<a id="grammar-Postcondition"></a>[后置条件](postconditions.md)描述函数返回时的义务。

属性放在函数定义之前。前置条件和后置条件可以重复声明，也可以交错排列。所有已声明的前置条件都必须满足，所有已声明的后置条件都需要建立。后置条件本身不声明函数终止。

<a id="grammar-ResultPredicate"></a><a id="result-binding"></a>后置条件通过闭包参数绑定返回值，参见[返回值绑定](postconditions.md#result-binding)。对先前状态的引用使用[旧状态表达式](old.md)，其当前接口仍有限制。

{{#rule contract.function.example}}

## 示例

```rust,ignore
use trust2_contract::prelude::*;

#[precondition(x < 16)]
#[postcondition(|result| result >= x)]
pub fn square(x: u8) -> u8 {
    x * x
}
```

前置条件将 `x` 限制在平方结果能够用 `u8` 表示的范围内。后置条件要求返回值不小于 `x`。

这个例子已支持前端提取和后端验证。前置条件和后置条件也可以分别使用，或在同一函数上声明多个。

方法上的条件可以引用 `self`。下面的契约能够提取并生成 WhyML：

```rust,ignore
pub struct Counter {
    value: u32,
}

impl Counter {
    #[precondition(self.value < 10)]
    #[postcondition(|r| r == self.value)]
    pub fn get(&self) -> u32 {
        self.value
    }
}
```


## 受信契约

`#[trusted]` 要求验证器采用函数已声明的契约，跳过函数体的证明。同一 crate 内的调用者仍须建立所有前置条件，之后可以使用后置条件。Why3 收到的是抽象 `val` 声明。普通 Rust 构建仍使用原来的函数体。

该属性适用于有函数体的安全、非泛型同步 Rust 函数。参数和返回值限于按值传递的定宽整数、布尔、字符和单元类型。递归组和无体声明需要独立支持。Rust 编译器与 Charon 仍会处理函数实现。契约作者负责确认实现满足声明的保证，以及实现的副作用和终止行为与验证模型的假设一致。

```rust,ignore
use trust2_contract::prelude::*;

#[trusted]
#[precondition(x >= 0)]
#[postcondition(|r| r >= 0)]
pub fn nonnegative(x: i32) -> i32 {
    x
}
```

{{#rule contract.function.boundary}}

## 实现边界 <a id="contract.function.boundary-title"></a>

- **前端 `rust-llbc`**：已支持普通函数和带函数体的方法上的前置／后置条件。
- **后端 `llbc-why3`**：已支持基本标量函数的契约验证；泛型函数和 trait 声明仍有翻译限制。

### 尚待补齐

**无函数体的声明（前端）。** 当前宏通过函数体携带条件，下面的写法无法展开：

```rust,ignore
trait Reader {
    #[postcondition(|result| result <= 100)]
    fn read(&self) -> u8;
}
```

这里需要能把条件保存到方法声明上，供后续处理实现和调用时使用。契约如何由实现沿用，以及是否允许加强保证，仍待明确。

**特殊函数形式（前端）。** `#[precondition(x < 100)] const fn f(x: u32) -> u32 { x }` 的展开会调用非常量辅助函数；`#[postcondition(|r| r > 0)] async fn f() -> u32 { 1 }` 则在前端提取时遇到尚不支持的协程类型。要覆盖这些形式，需要分别适配常量上下文，以及异步函数完成后得到的返回值。

## 为已有函数补写契约

`spec!` 声明一个带契约的转发函数。声明用限定路径指定目标函数，参数按声明顺序传入。Rust 检查调用的类型。

```rust,ignore
use trust2_contract::prelude::*;

spec! {
    #[precondition(x >= 0)]
    #[postcondition(|r| r == x)]
    pub fn abs_nonnegative(x: i32) -> i32 = i32::abs;
}

#[precondition(x >= 0)]
#[postcondition(|r| r == x)]
pub fn use_abs(x: i32) -> i32 {
    abs_nonnegative(x)
}
```

契约只作用于新入口 `abs_nonnegative`。直接调用 `i32::abs` 不会使用这份契约。验证采用 `#[trusted]` 的签名限制和语义，调用方证明前置条件，目标函数的后置条件由声明者保证。

## 幽灵输入与输出

在契约属性之前使用 `#[ghost(...)]` 可以声明仅用于证明的标量入参，以及零个或多个幽灵输出。每个输出给出显式见证表达式，其中的绑定名（下例中的 `value`）表示普通返回值；后续输出的见证表达式也可以引用前面声明的幽灵输出。

```rust,ignore
use trust2_contract::prelude::*;

#[ghost(offset: i32 => shifted: i32 = |value| value + offset, positive: bool = |value| shifted > 0)]
#[precondition(x >= 0 && x <= 100 && offset >= 1 && offset <= 100)]
#[postcondition(|r| r == x && shifted == r + offset && positive)]
pub fn checked(x: i32) -> i32 {
    x
}

#[ghost]
#[postcondition(|r| r == 7)]
pub fn caller() -> i32 {
    ghost!(let (answer, shifted, positive) = checked(7); 2 + 1);
    contract_assert!(positive && shifted == 10);
    answer
}
```

在带 `#[ghost]` 标注的函数内，调用带幽灵入参且无幽灵输出的函数可写 `ghost!(let r = f(x); g);`；调用带一个或多个幽灵输出的函数可写 `ghost!(let (r, g1, g2) = f(x); ...);`（无幽灵入参时省略分号和后续参数）。幽灵参数在被调函数的前置条件、后置条件以及行内证明标注（`contract_assert!`、`contract_assume!`、`split_case!`、`loop_invariant!`、`instantiate!` 和 `apply!`）中可见；幽灵输出在被调函数的后置条件中可见。调用点接收的幽灵绑定在所在语句块后续的行内证明标注及后续幽灵调用中可见，遵循词法作用域，同名的普通 Rust 绑定在其作用域内会遮蔽幽灵绑定。

幽灵实参与见证表达式支持基于变量和字面量的纯标量复合表达式，包括一元 `!` 与 `-`、算术/位/比较/布尔二元运算以及 `if`/`else`。支持的幽灵类型为 `bool`、`char` 和定宽有符号/无符号整数。幽灵签名适用于带函数体的安全、非泛型同步 Rust 函数。

验证构建会传入幽灵入参，并针对计算出的见证证明后置条件（同时检查复合幽灵表达式中的算术条件）。普通构建保留原 Rust 签名并仅执行一次普通调用，所有幽灵参数、见证与绑定都会被擦除。
