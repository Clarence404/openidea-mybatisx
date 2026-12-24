## 0.5.1

- Wrapper SQL tab: fixes variable chains from different methods being merged; chains are now scoped to the enclosing block.
- Wrapper SQL tab: `select(Class, Predicate)` is no longer mistaken for a boolean-guarded condition.
- Navigation: `userMapper.findById(...)` lookup now resolves a single mapper file instead of scanning every `*Mapper.java`.
- Performance: the Web panel snapshot is cached per project generation; Wrapper candidates and `resultType` completions use the host index instead of reading many files.
- `resultMap property` now jumps to `getXxx` / `isXxx` getters with correct JavaBean capitalization.
- i18n: plugin declarations use English source strings with a Chinese catalog; localization now also covers the plugin description and dialog titles.
- Wrapper tab now shows scan errors instead of an empty list; removed the unused `jpaStyle` setting and added regression tests for XML statement generation.
- Added What's New notes (`CHANGELOG.md`).

## 0.5.0

- Added the MyBatis-Plus Wrapper → SQL tab.
- Navigation: typed call to XML statement, `resultMap property` to entity field/getter, nested `select` to statement.
- One-click XML statement generation for mapper methods without SQL.
- SQL log restore: Hibernate, p6spy, log4jdbc and Druid formats; per-entry errors.
- Inspections: `${}` interpolation, missing WHERE on writes, numeric `!= ''`, wrapper `null` comparison.
- New commands: wrap as CDATA, convert to lower/upper camel case and copy.

## 0.4.0

- Mapper XML SQL runner with parameter dialog and result table.
- Read-only SELECT/WITH validation and JDBC-parameter filtering for real data sources.

## 0.3.0

- Five-tab Web panel, Mapper navigation, code generation, templates.
