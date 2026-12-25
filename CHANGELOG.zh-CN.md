# 更新日志

## 0.3.9

- 首次在插件市场发布，名称为 MyBatisX for OpenIDEA。

## 0.3.8

- 项目配置文件（如 `application-dev.yml`）里的数据源不用先连接过，直接就能选；生产配置仍然不读取。

## 0.3.7

- 代码生成：Schema 和数据表可以输入名称或注释搜索；不再自动选中第一张表，刷新后保留已选的表。

## 0.3.6

- 切换语言后，已经打开的面板几秒内会跟着变。原来一直停在打开时的语言。
- 刷新后要重新预览才能生成。

## 0.3.4

- 全部文字跟随 OpenIDEA 的语言。报错、通知、检查提示、运行 SQL 弹窗、结果页和设置页原来只有中文，
  现在中文界面显示中文，其他语言显示英文。
- 生成代码里的注释也跟随界面语言，自己保存过的模板不变。
- 提示选择模块不再用红色。

## 0.3.3

- 面板里「执行」只接受单条查询。以前粘贴的日志里有 UPDATE / DELETE，点一下就会执行；现在请到查询控制台执行。
- Wrapper 还原：直接写在参数里的 `selectList(new LambdaQueryWrapper<>()…)` 以前会丢条件，
  `service.lambdaQuery()…list()` 以前找不到，现在都能还原；范围从 80 个文件扩大到整个项目。
- 动态 SQL：对象参数会带上用到的字段，渲染时不再报缺少参数。
- 代码生成：选择模块后，包名、Mapper 子包、XML 目录按该模块已有的 Mapper 填好；支持 `dao` 等子包；先预览再生成。
- 同时打开几个大项目时，启动查找 Mapper XML 不再超时。
- 面板读取失败时可以重试，不再一直显示加载中。

## 0.3.2

- 代码生成页：数据源没连接时给出「连接」按钮，不再弹出盖住表单的报错。

## 0.3.1

- 修复大项目里小鸟面板一直加载：原来为每个 Mapper 单独搜一遍项目，超过 5 秒被中断。现在只搜一次。
- 打开项目时文件的小鸟一次性全部显示，不用等后台扫描。
- 修复 `${…}` 附近有中文时面板崩溃。

## 0.3.0

- 文件图标改为按内容判断，和 MybatisX 一致：根标签是 `<mapper>` 的 XML，叫什么名字都行。
- 运行 SQL 时按 Mapper 方法的参数类型自动选类型；值留空就是 NULL。
- PostgreSQL 的字符串只有含反斜杠时才写成 `E'…'`。

## 0.2.2

- 修复「运行 SQL」按钮点了没反应。弹窗开着时插件被闲置回收、数据库连接较慢，也都能正常运行。

## 0.2.1

- 修复带 `@Param` 的参数类型解析错误，对象参数的属性也能提示了。

## 0.2.0

MyBatisX 的第一个版本，基于 MyBatisX-R 0.5.1。

- 跳转图标和文件图标换成 MybatisX 的小鸟。
- 接口名、`<mapper>` 标签、注入的 Mapper 字段旁也有小鸟；用 `@MapperScan` 注册、没写 `@Mapper` 的接口也认。
- 按方法名生成 SQL 照 MybatisX 重写：输入时按实体字段提示，一次操作写好方法声明、import 和 XML 语句。
  `StartWith` 和 `EndWith` 按字面意思匹配（MybatisX 里两者是反的）。
- 修复带注解的字段类型解析错误。
- 补全：SQL 里的 `#{…}`、`property`、`column`、`refid`、`resultMap`、`collection`、语句 `id` 都会提示；
  类名填入全限定名；参数一律按 `@Param` 的名字。
- 新建的 Mapper XML 放到同包其他 Mapper 的 XML 旁边，没有先例时放到接口所在模块。
- 生成的语句标签和返回类型正确；补 `@Param` 不再错位，并自动加 import。
- 从表生成的代码会带上用到的 import，支持更多列类型，可以指定生成到哪个模块，XML 自带 `resultMap` 和全列片段。
- 预览静态 SQL 不用填参数；格式化 SQL 保留原来的换行和缩进。
- 减少误报：`${…}` 里的静态方法、`param1`、嵌套 `foreach` 的变量、`@Select({…})`。
- 去掉「生成 MyBatis-Plus CRUD 方法」：这些方法 `BaseMapper` 已经有了。

# MyBatisX-R 的更新

## 0.5.1

- Wrapper 还原：修复不同方法里的同名变量被合并成一条链的问题，现按声明所在代码块限定范围。
- Wrapper 还原：`select(Class, Predicate)` 不再被误判为带布尔守卫的条件。
- 导航：`userMapper.findById(...)` 只查找对应的 Mapper 文件，不再扫描全部 `*Mapper.java`。
- 性能：Web 面板快照按项目 generation 缓存；Wrapper 候选文件与 `resultType` 补全改用宿主索引，避免大量文件读取。
- `resultMap property` 跳转 getter 时按 JavaBean 规范正确大写（`getXxx` / `isXxx`）。
- 国际化：插件声明改为英文源文 + 中文 catalog，补全插件描述与对话框标题的翻译。
- Wrapper 页签在扫描失败时显示错误而不是空列表；移除未使用的 `jpaStyle` 设置，并为 XML 语句生成补充回归测试。
- 新增「新功能」说明（`CHANGELOG.md`）。

## 0.5.0

- 新增 MyBatis-Plus Wrapper 还原页签。
- 导航：类型化调用直达 XML 语句、`resultMap property` 跳实体字段/getter、嵌套 `select` 跳语句。
- Mapper 方法缺少 SQL 时可一键生成 XML 语句。
- SQL 日志还原支持 Hibernate、p6spy、log4jdbc、Druid，错误按条提示。
- 静态检查：`${}` 注入、无 WHERE 写语句、数值与 `''` 比较、Wrapper `null` 比较。
- 新增命令：包裹 CDATA、转小/大驼峰并复制。

## 0.4.0

- Mapper XML SQL 运行器，含参数对话框与结果表格。
- 只读 SELECT/WITH 校验与真实数据源的 JDBC 参数过滤。

## 0.3.0

- 五标签 Web 面板、Mapper 导航、代码生成、模板。
