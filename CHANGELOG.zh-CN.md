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
