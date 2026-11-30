# pipeline-viz：编译与验证管线探索工作台

对 `trust2-contract` 的完整验证管线提供强类型里程碑提取与交互式可视化：

```text
Rust + 契约宏
  → Stage 1: rustc -Zunpretty=expanded（过程宏展开与 TypeInvariant 生成）
  → Stage 2: spec_mir（mir_promoted 规格提取、Host MIR 擦除、Spec Drop 剥离与锚点合法性检查）
  → Stage 3: ULLBC（初始 CFG vs collect_specs 及微变换后的最终 CFG）
  → Stage 4: LLBC（控制流重构后的结构化语法树与规格闭包）
  → Stage 5: WhyML（可执行 Expr 与逻辑 Term 双态语法树及带源码定位的 .mlw）
  → Stage 6: Why3 / why3find（split_vc 拆分后的子目标公式、源码归因与证明证书）
```

## 构建与运行

首次构建前端静态资源：

```sh
npm exec --yes pnpm@11.25.0 -- --dir pipeline-viz/web install --frozen-lockfile
npm exec --yes pnpm@11.25.0 -- --dir pipeline-viz/web run build
```

启动本地可视化服务（默认监听 `http://127.0.0.1:5190`）：

```sh
cargo run -p pipeline-viz -- serve --port 5190
```

命令行直接导出单文件或工作区包的强类型 `PipelineRun` JSON：

```sh
cargo run -p pipeline-viz -- dump pipeline-viz/cases/01_contracts_and_overflow.rs -o trace.json
cargo run -p pipeline-viz -- dump --manifest cargo-verify/tests/end-to-end/non-copy-specs/Cargo.toml -o trace.json
```

## 目录结构

| 路径 | 职责 |
| --- | --- |
| `src/model.rs` | 跨阶段代数数据类型（`PipelineRun`、`StageOutcome<T>` 及六阶段视图契约） |
| `src/runner.rs` | 沙箱与工作区包编译调度、结构化 `rustc` 诊断解析与全链路串联 |
| `src/ir_view.rs` | Charon ULLBC / LLBC 强类型 AST 投影与源码 `Span` 对齐 |
| `src/whyml_view.rs` | `why3_ptree::MlwFile` 与 `NameMap` 的 `Term` / `Expr` 双态树投影 |
| `src/server.rs` | 仅绑定本机回环地址的 Rust HTTP 服务 |
| `cases/` | 独立的验证现象样例（契约与溢出、非 `Copy` 擦除、`Stuck` 归因、锚点合法性错误、类型不变量） |
| `web/` | TypeScript + React 多模块前端与分层 CFG 布局渲染 |
