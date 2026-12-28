# pipeline-viz：编译、PCG 与验证管线探索工作台

对 `trust2-contract` 的完整双轨编译、借用能力分析与验证管线提供强类型里程碑提取与交互式可视化：

```text
Rust + 契约宏
  → Stage 1: rustc -Zunpretty=expanded（过程宏展开与 TypeInvariant 生成）
  → Stage 2: spec_mir [R | S 分流]（R: Host MIR 擦除并走 mir_borrowck 导出 NLL 借用；S: 纯逻辑规格预存与锚点合法性检查）
  → Stage 3: ULLBC + Borrows（collect_specs 汇合规格闭包 + rustc NLL 借用集合 {bw} 跨 ULLBC 规范化迁移）
  → Stage 4: ULLBC-PCG（四阶段 Place Capability Graph 求解、汇合边与语句级锚点 [A..Z] 合成及 LLBC 落点对照）
  → Stage 5: Structured LLBC（控制流重构后的结构化语法树、规格闭包与合成 PCG 锚点内联视图）
  → Stage 6: WhyML（可执行 Expr 与逻辑 Term 双态语法树及带源码定位的 .mlw）
  → Stage 7: Why3 / why3find（split_vc 拆分后的子目标公式、源码归因与证明证书）
```

## 构建与运行

构建前端静态资源：

```sh
cd pipeline-viz/web && pnpm install --frozen-lockfile
pnpm run typecheck && pnpm run test && pnpm run build
```

启动本地可视化服务（默认监听 `http://127.0.0.1:5190`）：

```sh
cargo run -p pipeline-viz -- serve --port 5190
```

每个服务进程使用独立临时目录保存编辑源码和 Cargo 编译产物，退出时自动清理。
每次提取使用唯一指纹，保证重启服务或重复运行包预设时重新生成 trace。
编译、宏展开和证明子进程各有 120 秒执行期限；超时会结束子进程组并返回错误，后续请求可以继续执行。

命令行直接导出单文件或工作区包的强类型 `PipelineRun` JSON：

```sh
cargo run -p pipeline-viz -- dump pipeline-viz/cases/01_contracts_and_overflow.rs -o trace.json
cargo run -p pipeline-viz -- dump pipeline-viz/cases/06_choose_write_pcg.rs -o choose_write.json
cargo run -p pipeline-viz -- dump --manifest cargo-verify/tests/end-to-end/non-copy-specs/Cargo.toml -o pkg.json
```

## 目录结构

| 路径 | 职责 |
| --- | --- |
| `src/model.rs` | 跨阶段代数数据类型（`PipelineRun`、`StageOutcome<T>` 及七阶段视图契约） |
| `src/runner.rs` | 沙箱与工作区包编译调度、`--mir promoted --export-borrowck` 驱动与全链路串联 |
| `src/ir_view.rs` | Charon ULLBC / LLBC 强类型 AST 投影、NLL 借用集合迁移表与源码 `Span` 对齐 |
| `src/pcg_view.rs` | `ullbc-pcg` 四阶段能力图实时求解、锚点 `[A..Z]` 合成与内存态 `ullbc_to_llbc` 落点重构 |
| `src/whyml_view.rs` | `why3_ptree::MlwFile` 与 `NameMap` 的 `Term` / `Expr` 双态树投影 |
| `src/server.rs` | 仅绑定本机回环地址的 Rust HTTP 服务 |
| `cases/` | 独立的管线现象样例（契约溢出、非 `Copy` 擦除、`Stuck` 归因、锚点合法性拦截、类型不变量、`choose_write` 分支借用落点、借用迁移与四阶段演化） |
| `web/` | TypeScript + React 前端：双轨分流拓扑图、NLL 借用迁移对照、三栏落点追踪与四阶段能力图渲染 |
