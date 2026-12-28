把 IntelliJ IDEA 里 MybatisX 的用法带到 OpenIDEA，支持 MyBatis 和 MyBatis-Plus。

### 在 Mapper 和 XML 之间跳转

- **行号旁的小鸟**：在 Mapper 方法和它的 SQL 之间来回跳，注入的 Mapper 字段也能跳到接口。
- **在 XML 里按住 Ctrl 点击**（Mac 用 ⌘）：`refid`、`resultMap`、类名、属性、`#{参数}` 都能跳到定义；点 `<sql>`、`<resultMap>` 的 id，会列出用到它的地方。
- **重命名**：改接口、方法或 id 的名字，Java 和 XML 一起改。

### 写方法名，生成 SQL

在 Mapper 里输入 `selectByStatusAndAmountGreaterThan`，每一段都按实体字段提示。写完按 `Alt+Enter`，方法声明、`import` 和 XML 语句一次写好。`count`、`update`、`delete`、`insertBatch` 也一样。

### 在 XML 里直接运行查询

点 `<select>` 旁边的 ▶，选 `application-dev.yml` 里的连接，填好参数。边填边看最终的 SQL，运行后直接看结果。只执行只读查询，生产环境的配置不会列出来。

### 还有这些

- **从表生成代码**：实体、Mapper、XML、Service 和 Controller，包名跟着项目走，先预览再写入，已有的文件不覆盖。
- **日志还原成 SQL**：粘贴 `Preparing:`、`Parameters:` 日志，得到能直接复制、执行的 SQL，也认得 Hibernate、p6spy 和 Druid 的格式。
- **XML 补全和检查**：表名、列名、属性、参数和类名都有提示，缺 SQL 的方法、不存在的参数会标出来。
- **预览**动态 SQL 和 MyBatis-Plus 的 Wrapper，格式化 SQL，生成 `@Param` 注解，代码模板也能自己改。

### 从哪里开始

打开一个 Mapper 接口，项目索引完就能看到小鸟。面板在左侧工具栏的小鸟图标里，其他命令在编辑器的右键菜单里。

本插件和 MyBatisX-R 装一个就行，两个都装，图标会出现两份。

---

[文档和源码](https://github.com/Clarence404/openidea-mybatisx) · [反馈问题](https://github.com/Clarence404/openidea-mybatisx/issues)

基于 iSaddam 的 [MyBatisX-R](https://github.com/iSaddam/OpenIdea-MybatisX)，图标和方法名规则来自 [MybatisX](https://github.com/baomidou/MybatisX)（也常写作 MyBatis-X、MyBatis X）。本插件与这两个项目没有隶属关系。
