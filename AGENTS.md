# 项目开发规范

## 技术栈与沟通

- 项目使用 Vue 3、Vite、Rust 和 Axum。
- 默认使用中文回复，表达简洁，无需解释 React 或 Rust 的基础概念。

## 项目结构与模块职责

- `crates/veydeck` 提供主控服务，负责提供 Web 界面并与各个 `veydeck-agent` 进程通信。
- `crates/veydeck-agent` 包含分布式运行的 `veydeck-agent` 程序。该程序仅与 `veydeck` 通信，本机通信使用 Unix 套接字，跨节点通信使用 HTTPS。
- `frontend` 包含基于 Vue 3 和 Vite 的控制台前端，源码位于 `src/`，静态资源位于 `public/`。
- `docs` 存放架构文档、设计文档和目标规格说明。

## 开发流程与检查命令

- 编写任何代码前，先说明拟采用的方案，等待用户确认后再动手。需求不明确时，先向用户提问并澄清。
- 若缺陷源于后端、引擎、状态机或生命周期时序，必须先从源头修复，禁止用前端临时补丁掩盖问题。只有确认根因在前端时，才调整前端逻辑。
- 修改前端代码后，依次运行 `pnpm -C frontend format` 和 `pnpm -C frontend lint`。在 `frontend` 目录内可直接运行 `pnpm format` 和 `pnpm lint`。
- 使用 `pnpm -C frontend build` 进行前端类型检查和构建。
- 修改后端 Rust 代码后以及创建拉取请求（PR）前，运行 `cargo fmt` 和 `cargo clippy --all-targets --all-features -- -D warnings`。

## 后端 API 与路由

- HTTP 方法必须与操作意图一致。读取使用 `GET`，创建或复杂查询使用 `POST`，更新使用 `PUT` 或 `PATCH`，删除使用 `DELETE`。
- 全局节点管理路由统一使用复数前缀，末尾标明操作，例如 `/api/v1/nodes/list`。
- 单个节点的操作路由统一使用单数前缀，节点 ID 紧跟前缀，末尾标明操作，例如 `/api/v1/node/{node_id}/detail`。

## 代码风格与命名

- 优先选用能清楚表达业务含义的名称，例如 `device_fingerprint`、`scan_results`。
- Rust 代码遵循 `rustfmt` 默认格式。函数和模块使用 `snake_case`，类型使用 `UpperCamelCase`。

### 核心领域术语

- **主控（Master）** 指控制平面的中央管理服务 `veydeck`，是控制平面唯一的权威数据源。
- **本地节点（Local Node）** 指在主控所在主机上注册并运行的默认节点，标识为 `'local'`。代码、文档和本地化文案中禁止使用“虚拟本地节点”（virtual local node）、“主节点”（primary node 或 master node）或“主控节点”（master control node）等称呼。
- **节点（Node）** 指平台管理的本地节点以外的计算节点。统一称为“节点”（node），避免使用“被控节点”（controlled node）等称呼。

### 前端 UI 与液态玻璃

- 前端业务界面必须提供稳定、可检索的 DOM 标记，便于调试和自动化操作。优先使用 `data-page`、`data-ui` 和 `data-slot`，仅在语义上确实需要全局唯一标识时使用 `id`。
- 优先使用 Veydeck 自研 UI 组件，通过 `@/components/ui` 引入。已有组件能满足需求时，直接复用。
- 自定义侧栏、工具栏等区域统一使用 `VeyGlassSurface`，默认继承 `VeyGlassProvider` 的全局液态玻璃开关。已支持玻璃材质的组件无需重复包裹。
- 禁止在业务代码中用自定义渐变、模糊或阴影模拟液态玻璃效果。
- UI 验收必须在浅色和深色主题下分别开启、关闭液态玻璃，覆盖全部四种组合，检查材质切换、文字可读性和选中状态是否清晰。

## 注释与文档

- 为前后端的函数、结构体和模块编写中文文档注释。注释应提供有用信息，避免无意义的重复。
- Rust 模块内部的文档注释使用 `//!`，函数、结构体等条目上方的文档注释使用 `///`。遵循 `cargo doc` 规范，确保生成的文档清晰易读。
- 文档内容统一使用中文，包括 README 和设计文档。
- `CHANGELOG.md` 面向用户，说明用户可感知的变化，避免罗列实现细节和内部重构。

## 提交与拉取请求

- 提交信息遵循约定式提交（Conventional Commits）规范，使用 `feat:`、`fix:`、`chore:`、`docs:`、`refactor:`、`style:` 或 `build:` 等前缀。
- 每次提交应聚焦一个主题，清楚说明改动。尽量将重构与行为变更分开提交。
