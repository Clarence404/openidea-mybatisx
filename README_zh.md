# MyBatisX-R

MyBatisX-R 是面向 OpenIDEA 的 Rust/WebAssembly 版 MyBatisX。编辑器能力以本机安装的
IntelliJ MyBatisX 1.8.0 为行为基线。Web 面板参考 OpenIDEA 的 MyBatisCodeHelperPro
布局，相关归属信息记录在 `NOTICE` 中。部分 OpenIDEA 交互方式与 IntelliJ 不同。

## Mapper XML 类名跳转

将光标放在 `resultMap type`、语句的 `resultType` 或 `parameterType`、`collection ofType`
或 `javaType` 中的 Java 类名上，然后执行 Go to Definition。插件会搜索项目 Java 符号和
匹配的源文件名，并校验全限定类型的包名，最后返回类声明位置。简单类名可能对应多个
目标，找不到类时不会返回目标。

在 OpenIDEA 重新构建后已验证，`AreaMapper.xml` 中的 `resultType` 可以跳转到
`ProvincePo.java` 的类声明，`selectProvince` 语句 id 可以跳转到 Java 方法。

## 编辑器功能

- Mapper 接口与 XML 之间互相跳转、行号槽标记和语句 id 跳转。
- XML 中的 `#{param}` 可以跳转到 Java 参数或实体字段，`column=` 与 `property=` 可以
  跳转到实体字段或 getter，`<association select>`/`<collection select>` 可以跳到同命名
  空间语句 id。
- 普通类中的 `userMapper.findById(...)` 类型化调用可以直接跳到对应 XML 语句 id，与
  Mapper 接口内方法跳转一致。
- 提供 XML 标签、类名、参数名和实体字段补全。
- 检查缺少 namespace、语句 id 不匹配和无法解析的参数；新增 `${}` 文本拼接注入风险、
  无 WHERE 的 `<update>`/`<delete>`、数值类型用 `!= ''` 误判 0 为空，以及 Wrapper
  `eq(col, null)` 等恒假条件提示。
- 快速修复包括为 `@Select` 风格注解生成 SQL、生成 `@Param` 注解，以及在 Mapper XML
  中为缺少语句的方法一键生成 XML 语句（XML 不存在时按配置路径创建整个文件）。
- 重命名 Mapper 方法时同步重命名 XML 语句 id，反向重命名也支持。Java 调用点由 IDE
  自身的重命名能力覆盖。
- SQL 注入支持 Mapper XML 中的语句正文，包括 `if` 和 `foreach` 分支，也支持
  `@Select`、`@Insert`、`@Update`、`@Delete` 中的 SQL 高亮。
- XML 代码片段位于 `snippets/mybatis-xml.json`，包含 `select`、`insert`、`update`、
  `delete`、`resultMap`、`foreach` 和 `if`。

## Web 面板

左侧的 MyBatisX-R Web 面板包含六个标签页。

- Mapper 导航。左侧显示 Mapper 和方法树，支持仅显示问题项。右侧显示方法与 XML
  详情，包括参数、返回类型、语句正文、文件路径和跳转按钮。
- SQL 日志。支持带类型参数还原、剪贴板导入、忽略表、逐条复制、导出到 Output 面板、
  对已连接数据源执行查询，以及查看查询结果。支持 MyBatis `Preparing:`/`Parameters:`、
  Hibernate 5/6 binding、p6spy、log4jdbc 和 Druid 日志格式；批量还原时单条失败不会
  中断其他条目，错误会标明“第 N 条 SQL”及原因。读取和执行都由用户主动触发。
- 代码生成。支持数据源、schema、数据表选择，实时列元数据、生成设置、文件预览和
  生成操作。已有的非实体文件不会被覆盖，已有实体会在确认后逐字段合并。
- 动态 SQL。支持选择语句、填写 JSON 参数，在本地计算 `if`、`choose`、`where`、`set`、
  `trim`、`foreach` 和 `include`，并支持复制 SQL、导出到 Output 面板和对已连接数据源
  执行查询。
- Wrapper 还原。静态解析 Java 中的 `LambdaQueryWrapper`、`QueryWrapper`、
  `LambdaUpdateWrapper` 和 `UpdateWrapper` 链，还原成 `SELECT`/`UPDATE`/`DELETE`
  预览：支持 `eq/ne/gt/ge/lt/le`、`like` 族、`between`、`in`、`isNull`、`apply`、
  `exists`、`and/or/nested`、`orderBy*`、`groupBy`、`having`、`set/setSql` 等；
  `if (...) { wrapper.eq(...) }` 守卫与 `eq(condition, col, val)` 布尔守卫会变成面板
  开关；实体 `@TableName`/`@TableField` 用于解析表名与列名；每条 `?` 对应参数来源
  表达式；无法识别的方法会列出而不是静默丢弃。全程不连接数据库，只有 `SELECT` 可选
  当前数据源执行。
- 模板。提供 Entity、Mapper、XML、Service、Service Impl、Controller 六个持久化模板，
  支持变量参考、渲染预览和恢复默认值。自定义模板会应用到新创建的文件。

面板设置和模板通过插件 storage capability 保存。数据库元数据只会在选择数据源、schema
或数据表后加载。

## Mapper XML SQL 运行器

Mapper XML 中的每个 `<select>` 语句都会获得一个 `run` 行号槽操作。隐藏命令
`MyBatisX-R: 运行当前 SQL` 在传入语句 id 时提供相同流程。

1. 将光标放在 `<select>` 语句内，或者点击该语句的行号槽操作。
2. 在参数对话框中选择一个发现到的非生产 Spring/MyBatis 配置文件。运行器会检查
   `application*` 和 `bootstrap*` 文件，支持 `yml`、`yaml`、`properties` 和 `toml`
   扩展名，跳过构建/依赖目录，并从文件名、路径段、激活 profile 和多文档 `on-profile`
   中排除生产环境标记（`prod`、`production`、`prd`、`release`、`uat`）。同目录的
   `application.yml`/`bootstrap.yml` 基础配置会与选中的 profile 文件合并。
   `${VAR:default}` 占位符会展开；URL 或用户名中无法解析的占位符会跳过该配置。只保留
   宿主数据源认识的连接选项（`statement_cache_capacity`、`connect_timeout`、
   `application_name`、`timezone`、`charset`、`collation`，SQLite 额外允许 `mode`）；
   JDBC 专有参数（`useSSL`、`serverTimezone`、`characterEncoding` 等）会被丢弃，因为
   宿主会把额外属性当会话变量执行，MySQL 会因此连接失败。
3. 填写收集到的 `#{...}` 参数和动态测试参数。表单支持文本、数字、布尔值、`NULL`
   和 JSON 数组。`foreach` 集合参数会识别为数组，循环局部变量 `item` 和 `index` 不会
   作为外部参数显示。
4. 确认运行。运行器会渲染支持的 `if`、`choose`、`where`、`set`、`trim`、`foreach` 和
   `include` 节点，创建或更新名为 `MyBatisX-R / ...` 的宿主数据源，只按连接前后快照
   匹配本次新增的宿主连接 ID，并打开结果表。插件不会直接改写
   `.openidea/data-sources.toml`；如果宿主拒绝空数组 `data-source = []`，会停止并提示
   用户在数据库工具窗口修复数据源。结果视图显示列、最多 100 行、执行耗时、当前配置和
   复制 SQL 操作。

运行器接受 MySQL/MariaDB、PostgreSQL、Oracle、SQL Server、ClickHouse 和 SQLite 的常见
JDBC URL。用户名和密码会传递给宿主的安全凭据存储，不会写入普通插件设置或日志消息。

Mapper XML 入口只允许执行单条只读 `SELECT` 或 `WITH` 查询。`${...}` 文本插值、写入和
DDL 关键字、多语句、可执行 SQL 注释以及 `FOR UPDATE` 等行锁子句会在调用宿主查询 API
之前被拒绝。校验按目标方言处理 MySQL/MariaDB、PostgreSQL、SQL Server、Oracle、
ClickHouse 和 SQLite，包括引号标识符、行注释/块注释、嵌套注释、美元引号/heredoc 和
Oracle q-quote。参数按方言安全转义（MySQL/ClickHouse 使用 `\\` 和 `''`，PostgreSQL
使用 `E''`，SQL Server 使用 `N''`）；MySQL/PostgreSQL 中反斜杠转义存在歧义且任一解释
可能执行额外语句时会被拒绝。SQL 执行始终由用户主动发起。

## 命令和资源

命令包括语句生成、Mapper XML 生成、`@Param` 生成、CRUD 生成、数据库代码生成、SQL
格式化、剪贴板 SQL 日志还原、静态 SQL 预览、Mapper/XML 对应文件跳转、包裹为 CDATA、
转换为小驼峰/大驼峰并复制，以及 OpenIDEA Search Everywhere 分类。命令标题与权限说明
使用英文源文，中文翻译由 `locales/zh-CN.json` 提供。

`MyBatisX-R: 预览当前静态 SQL` 接受可选的 JSON 对象参数，替换标量 `#{}` 和 `${}` 值，
然后复制结果。不支持 OGNL 和动态标签。

XML 代码片段定义在 `snippets/mybatis-xml.json`，包含 `select`、`insert`、`update`、
`delete`、`resultMap`、`foreach` 和 `if`。插件图标和 `*Mapper.xml` 文件图标在 `icons/`
下提供浅色和深色版本。插件图标是根据已批准的图稿描摹的小鸟标记，文件大小保持在
16 KiB 限制以内。

## 性能说明

OpenIDEA 为编辑器 provider 提供 50 ms 软预算和 500 ms 硬上限。因此定义跳转通过宿主
索引解析 XML，先按 namespace 使用 `search_text`，再查找同名文件，不会读取项目中的全部
XML。解析过程保留字节长度，多字节注释不会导致偏移变化。

## 构建

```sh
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
openidea-plugin check .     # 校验 manifest 和 capabilities
openidea-plugin build .     # 编译 wasm32-wasip2 到 dist/
openidea-plugin link .      # 在 OpenIDEA 中重新加载当前目录进行开发
```

`dist/` 由构建命令生成，不应提交。修改 manifest 的引擎范围前，先确认
`openidea-plugin --version` 报告的插件 API 为 1.22。

## Capabilities

- `project.read`、`editor.read`、`editor.write` 和 `storage` 是必需权限，用于解析
  Mapper/XML 符号、在编辑器中应用快速修复和重命名，以及保存面板设置和模板。
- `project.write` 是可选高风险权限，用于生成 Mapper XML 或数据库代码，包括创建缺失文件、
  合并已有实体且不覆盖非实体文件。
- `database.schema` 是可选权限，用于读取代码生成标签页所选数据源的表和列元数据，并为
  Mapper XML SQL 执行通过连接前后快照解析非敏感的宿主连接 id。
- `database.query` 是可选高风险权限，仅在用户点击 SQL 日志或动态 SQL 标签页的执行按钮，
  或运行 Mapper XML 的 `<select>` 时使用。插件不会自动执行 SQL，Mapper XML 运行器仅允许
  经过方言校验的只读 `SELECT`/`WITH` 查询。
- `database.sources` 是可选权限，仅在用户运行 Mapper XML 的 `<select>` 时使用。它读取
  用户选择的非生产 `application*` 或 `bootstrap*` 项目配置，并将凭据保存到宿主安全
  凭据存储，而不是普通设置；不会直接写入 `.openidea/data-sources.toml`。
- `run.output` 是可选权限，仅在用户将还原 SQL 或预览 SQL 导出到 Output 面板时使用。
- `clipboard` 和 `clipboard.read` 仅用于用户主动执行的剪贴板导入和复制操作。插件不会在
  后台轮询剪贴板内容。

## 更新日志

`CHANGELOG.md` 记录每个版本的变化，插件设置页的「新功能」会展示它（中英双份，
中文见 `CHANGELOG.zh-CN.md`）。

## 已知差距

- OpenIDEA 会先将 Java 方法声明上的 Go to Definition 解析为 Find Usages，插件无法优先
  接管。等价的 `MyBatisX-R: 跳转到 Mapper / XML` 命令已经验证可以打开对应 XML 语句 id，
  例如 `selectProvince` 位于 `AreaMapper.xml:6`。方法行上的行号槽箭头不一定稳定出现，
  因此点击行为尚未完全验证。
- Search Everywhere 已完成现场验证。搜索 `selectProvince` 会返回 Java 方法和 XML 语句，
  并分别打开 `AreaMapper.java:21` 和 `AreaMapper.xml:6`。之前的 2 秒超时来自扫描整个项目，
  当前候选项改为使用宿主索引。
- 补全、诊断、`@Param` 快速修复、SQL/XML 格式化、生成文件和已有 XML 复用均通过独立的
  MockHost 测试。早期的原生 MyBatisX 工具窗口和右侧工具栏图标已在 IDE 中验证。
- 重命名编辑已通过测试验证 Java 到 XML 和 XML 到 Java 两个方向。IDE 会显示内联重命名
  提示。通过 IDE 对话框实际应用重命名，以及新 XML 代码片段尚未确认，因为测试窗口中的
  对话框和临时文件自动化没有生效。
- 六标签 Web 面板已在 OpenIDEA 中重新构建并加载（0.5.1）。Mapper 树和详情、代码生成
  空状态、模板预览已现场验证。动态 SQL 列表和参数控件可以渲染，自动化 UI 没有捕获完整的
  渲染按钮点击，因此端到端点击仍未验证。新增的 Wrapper 标签页已通过 MockHost 集成测试
  覆盖 RPC 全链路（`wrapperChains` / `renderWrapper`，含开关、实体列名映射与参数来源），
  其渲染出的 `SELECT` SQL 已在本地真实 MySQL 8 的 `navitrip.user_account` 上执行成功；
  新标签页的界面点击流程尚未在 IDE 中实际点过。代码生成需要 `database.schema`，SQL 日志、
  动态 SQL 或 Wrapper 的执行需要 `database.query`。
- Mapper XML `<select>` 行号槽操作、参数对话框、非生产配置发现和结果对话框已用真实
  MySQL 8（127.0.0.1:3306，`navitrip` 库）完成现场验证：常量查询返回 1 行，带
  `#{username}` 的语句通过参数表单返回真实 `user_account` 记录，统计语句返回真实行数。
  含 `${}` 文本拼接的语句被安全限制拒绝，`<update>` 语句不提供运行入口。
- 写入插件数据源前会丢弃 JDBC 专有参数（`useSSL`、`serverTimezone`、`characterEncoding`
  等）：宿主会把数据源的额外属性当成 `SET SESSION` 语句执行，MySQL 会直接报
  `Unknown system variable 'useSSL'` 导致连接失败。
- 没有持久化的常量时间类索引，定义会在查询时解析。
- Smart JPA 生成仅支持方法名解析，尚未实现完整的上游对话框。宿主没有提供多字段对话框
  API，无法进行更接近的移植。
- 尚未实现 Maven/Gradle 集成和磁盘上的 live template 文件。自定义模板保存在插件存储中。
- 暂不支持 Kotlin Mapper 接口，目前只支持 Java。
