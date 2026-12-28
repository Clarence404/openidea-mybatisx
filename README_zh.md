# MyBatisX for OpenIDEA

把 IntelliJ 的 MybatisX 搬到 OpenIDEA：同样的小鸟图标，同样的用法。

本插件基于 [MyBatisX-R](https://github.com/iSaddam/OpenIdea-MybatisX)（Apache-2.0）修改，图标、方法名规则和测试样例来自
[MybatisX](https://github.com/baomidou/MybatisX)（Apache-2.0），与这两个项目的作者没有隶属关系。

本插件和 MyBatisX-R 装一个就行：两者功能重叠，同时启用时图标、补全和检查都会出现两份。
这里不同的地方：图标和方法名规则与 MybatisX 一致，并用它自己的样例核对过；能还原直接写在参数里的 Wrapper 和
`service.lambdaQuery()` 链；面板在有几百个 Mapper 的项目上试过。

需要 OpenIDEA 0.1.63 或更高版本，更早的版本在市场里装到的是 0.3.13。

## 小鸟跳转

![Mapper 接口和它的 XML，方法和语句旁都有小鸟图标](screenshots/navigation.webp)

- Mapper 方法和接口名旁的红头巾小鸟：跳到 XML 语句或 `<mapper>`。
- XML 语句和 `<mapper>` 旁的青头巾小鸟：跳到 Mapper 方法或接口。
- 注入的 Mapper 字段（`@Autowired`、`@Resource`、构造器注入）旁的青头巾小鸟：跳到 Mapper 接口。

图标来自后台索引，不用现查。没写 `@Mapper` 的接口，名字以 `Mapper`、`Dao` 结尾或在 `mapper`、`dao` 包下也算。

## XML 里的跳转

按住 Ctrl 点击：

- `refid`、`resultMap`、`extends`、`select`：跳到定义，写了 namespace 的跳到别的 Mapper。
- `<sql id>`、`<resultMap id>`：反过来跳到用到它的地方，有多处时列出来选。
- `<select id>` 等语句：跳到 Mapper 方法。

## 按方法名生成 SQL

![输入 selectByPrice 时的提示，右边是按 selectByTitleContainingAndStockGreaterThan 生成的语句](screenshots/method-names.webp)

在 Mapper 接口里直接写方法名，边写边按实体字段提示；写完按 `Alt+Enter` 选「按方法名生成 SQL」，
会一次写好方法声明、`import` 和 XML 语句。

| 写法 | 例子 |
| --- | --- |
| 查询 | `selectById`、`selectOneByTitle`、`selectAllByAgeOrderByAgeDesc`、`selectTitleAndAgeById` |
| 计数 | `countByAge` |
| 更新 | `updateAgeAndContentById`、`updateSelective` |
| 删除 | `deleteByIdIn` |
| 插入 | `insertAll`、`insertSelective`、`insertBatch`、`insertBatchWithAll`、`insertBatchWithUnion` |

- 动词：`select get look find list search query`、`count`、`update modify set`、`delete del cancel`、`insert add new`。
- 条件后缀：`Equals Is Between LessThan LessThanEqual GreaterThan GreaterThanEqual Before After IsNull IsNotNull NotNull
  Like NotLike StartWith EndWith Containing Not In NotIn True False IgnoreCase`，用 `And`、`Or` 连接。
- 实体取自 `BaseMapper<实体>`，没有时取 XML 里的 `resultMap`。父类字段也算。
- 不用 MyBatis-Plus 时，集合、数组、Map 和项目里的其他类不算列。`resultMap` 写了一半以上的字段时，只算它写了的，
  以及它没写、但和列同名、又在同一个 XML 里用到的。
- 方法已经声明了参数时，先按名字对应，再按类型，同一类型有几个时按顺序。
- 没有条件的更新和删除不会生成。
- 实体有 `@TableLogic` 时，查询跳过已删除的行，删除改成更新。

和 MybatisX 不同的地方：`StartWith` 生成 `CONCAT(x, '%')`，`EndWith` 生成 `CONCAT('%', x)`；MybatisX 里两者是反的。

## 运行 SQL

点 `<select>` 旁边的 ▶，选连接、填参数。边填边看最终的 SQL，值和类型对不上时会说明原因。

![「运行 SQL」弹窗：两个参数和渲染后的 SQL](screenshots/run-sql.webp)

## 从表生成代码

在面板的「代码生成」里选表，先预览再写入，已有的文件不覆盖。

包名跟着项目走：从已有的 Mapper 看出基础包、实体子包（`domain`、`entity`、`bean.model`）和 Mapper 子包，填好后可以改。表已经有实体时，
不管它在哪个包、哪个模块，都只补缺的字段。模块里已有同名的 Mapper、Service、Controller 时，用已有的。

![「代码生成」页：选好表，右边是实体的预览](screenshots/code-generation.webp)

## 日志还原

![「SQL 日志」页：从日志还原出的查询、更新和插入](screenshots/sql-log.webp)

## 其他功能（来自 MyBatisX-R）

XML 补全和检查、`@Param` 生成、重命名同步、SQL 格式化、从数据库表生成代码、SQL 日志还原、动态 SQL 预览、
Wrapper 还原。入口在左侧的小鸟面板和编辑器右键菜单。

## 还没做到的

- 「按方法名生成 SQL」的高级弹窗（勾选字段、`<if>` 判断）。
- Kotlin 的 Mapper 接口。
- 批量插入等语句按数据库方言自动选择；Oracle 的写法用 `insertBatchWithAll`、`insertBatchWithUnion`。

## 权限

不访问网络，不启动进程，也不读写项目以外的文件。读取项目、读写当前文件和插件自己的存储是必需的，其余可选，安装时会询问：

| 权限 | 用途 |
| --- | --- |
| `project.write` | 写 Mapper XML 和生成的代码。已有文件不覆盖；Mapper XML 的 namespace 对不上或有语法错误时也不覆盖，会提示要改什么。已有实体只补缺少的字段。 |
| `database.sources` | 点「连接」或「运行 SQL」时，按 `application-dev.yml` 这类配置文件添加数据源。不使用生产和预发配置：名字里带 `prod`（`product-service` 这类业务名除外）、以 `prd` 开头或结尾的，以及 `uat`、`pre`、`pro`、`stg`、`stage`、`staging`、`online`、`live`、`release`、`gray`、`formal`、`official`、`shengchan`、`zhengshi`、`yufa`，后面带数字的（`prod1`）也算，写在 `resources-online`、`deploy/online` 这类目录名里也算。公共配置文件会读，用来判断激活的是哪个环境：激活了生产，同一目录和它的 `config/` 里的公共文件都不用。一个文件里写了多个环境时，只排除生产的和限定云平台的部分。密码存入 IDE 的安全存储，只用于保存时的那台服务器：地址、用户名或连接参数变了就是新的数据源，不带旧密码。你在 IDE 里填的密码会一直保留，直到配置文件里的密码改了；为了看出改没改，插件只记一个 4 位的校验值，不记密码。 |
| `database.schema` | 代码生成时读取 Schema、表和字段。 |
| `database.query` | 点「执行」时运行语句。只接受单条只读的 `SELECT` / `WITH`，写语句和 `setval` 这类已知会写数据的函数会被拒绝。你自己写的函数认不出来，有顾虑时请用只读账号。从表生成代码时，还会查一次系统表，看主键是不是由数据库生成（`auto_increment`、identity）；没有这项权限时，按项目里已有的实体和 `id-type` 配置来写。 |
| `run.output`、`clipboard`、`clipboard.read` | 显示和复制 SQL；只在你要求时读取剪贴板里的日志。 |

## 构建

构建后在 **设置 › 插件** 里把这个文件夹作为开发中的插件加载。


```sh
cargo test
openidea-plugin build .
```
