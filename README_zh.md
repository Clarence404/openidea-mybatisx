# MyBatisX

把 IntelliJ 的 MybatisX 搬到 OpenIDEA：同样的小鸟图标，同样的用法。

本插件基于 [MyBatisX-R](https://github.com/iSaddam/OpenIdea-MybatisX)（Apache-2.0）修改，图标、方法名规则和测试样例来自
[MybatisX](https://github.com/baomidou/MybatisX)（Apache-2.0），与这两个项目的作者没有隶属关系。

## 小鸟跳转

- Mapper 方法和接口名旁的红头巾小鸟：跳到 XML 语句或 `<mapper>`。
- XML 语句和 `<mapper>` 旁的青头巾小鸟：跳到 Mapper 方法或接口。
- 注入的 Mapper 字段（`@Autowired`、`@Resource`、构造器注入）旁的青头巾小鸟：跳到 Mapper 接口。

图标来自后台索引，不用现查。没写 `@Mapper` 的接口，名字以 `Mapper`、`Dao` 结尾或在 `mapper`、`dao` 包下也算。

## 按方法名生成 SQL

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
- 没有条件的更新和删除不会生成。

和 MybatisX 不同的地方：`StartWith` 生成 `CONCAT(x, '%')`，`EndWith` 生成 `CONCAT('%', x)`；MybatisX 里两者是反的。

## 其他功能（来自 MyBatisX-R）

XML 补全和检查、`@Param` 生成、重命名同步、SQL 格式化、从数据库表生成代码、SQL 日志还原、动态 SQL 预览、
Wrapper 还原。入口在左侧的小鸟面板和编辑器右键菜单。

## 还没做到的

- 「按方法名生成 SQL」的高级弹窗（勾选字段、`<if>` 判断）。
- Kotlin 的 Mapper 接口。
- 批量插入等语句按数据库方言自动选择；Oracle 的写法用 `insertBatchWithAll`、`insertBatchWithUnion`。

## 构建

```sh
cargo test
openidea-plugin build .
```
