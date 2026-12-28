# Changelog

## 0.3.11

- Typing full-width punctuation (`，` `；`) in a Java file no longer crashes the plugin.
- Generating never replaces a mapper XML you wrote. When its namespace does not match the interface, or it has
  a syntax error, you are told what to fix and no file is changed. It used to be replaced with a new one.
- Security: the read-only check covers more ways to hide a write in a query: backslashes in MySQL's double
  quotes, lone carriage returns, non-ASCII names before `$$`, SQL Server statements without a semicolon, and
  functions such as `setval` and `dblink_exec`.
- More production and staging configurations are recognized: `prod1`, `hcprod`, `online`, `pre`, `stg` and
  others, profiles in `.properties` documents and lists, and data sources named after them. Only the part of the
  path inside the project counts.
- `${name}` in a configuration file uses the property of that name in the same file before its default.
- A query runs on the data source shown in the panel, also after a refresh. When the configuration file points
  to another server, connect again first.
- Renaming a `#{user.name}` no longer changes `#{user.id}` and other placeholders.
- SQL from method names no longer takes the column of an `<association>` or `<collection>` for the entity's own.
- Dynamic SQL understands `!`, `&&`, `||`, negative numbers and escaped `&gt;=` in `test`, and stops at a null
  guard. A symbol it does not know is an error; it used to be skipped, which could turn a condition around.

## 0.3.10

- Security: a saved database password stays with the server it was saved for. When the address, port,
  database, user or any other connection setting in a configuration file changed and the file no longer had
  a password, the password saved for the old server was sent to the new one. A changed target is now a new
  data source, and the old one is removed together with its password. A password you typed in the IDE is
  asked for again after such a change, and once after this update.

## 0.3.9

- First release on the marketplace, as MyBatisX for OpenIDEA.

## 0.3.8

- The data sources in the project's configuration files, such as `application-dev.yml`, are listed before
  they were ever connected. Production profiles are still left out.

## 0.3.7

- Code generation: search the schemas and tables by typing a name or a comment. No table is chosen until
  you choose one, and a refresh keeps your choice.

## 0.3.6

- An open panel follows a change of language within a few seconds. It used to keep the language it was
  opened with.
- Generate stays off after a refresh until the files are previewed again.

## 0.3.4

- Everything follows the language of OpenIDEA. Errors, notifications, inspections, the Run SQL dialog, the
  results and the settings were only in Chinese; they are now in English unless the IDE is in Chinese.
- Comments in generated code follow the language too. Templates you saved are kept.
- Choosing a module is asked for in a plain note instead of a red one.

## 0.3.3

- Running SQL from the panel only accepts a single query. An UPDATE or DELETE from a pasted log used to
  run at once; it now opens in the Query Console.
- Wrapper SQL reads wrappers written as an argument (`selectList(new LambdaQueryWrapper<>()…)`), which lost
  their conditions, and `service.lambdaQuery()…list()`, which was not found. It covers the whole project
  instead of 80 files.
- Dynamic SQL fills in the fields of object parameters, so a statement renders without a missing parameter.
- Code generation: choose a module and its packages and XML directory are filled in from its mappers;
  mapper packages other than `mapper`; preview before generating.
- Looking for mapper XML at startup no longer runs out of time with several large projects open.
- A panel that cannot load offers a retry instead of loading forever.

## 0.3.2

- Code generation shows which data source is not connected and connects it with a button, instead of an
  error over the form.

## 0.3.1

- The panel loads in large projects: it looked for the XML of each mapper with a search of its own and
  was stopped after 5 seconds.
- The file birds appear at once when a project opens.
- No more crash in the panel when a `${…}` stands near Chinese text.

## 0.3.0

- File icons follow the content, as in MybatisX: XML whose root is `<mapper>`,
  whatever it is called.
- Run SQL preselects parameter types from the mapper method, and an empty value is NULL.
- PostgreSQL strings are written `E'…'` only when they hold a backslash.

## 0.2.2

- Run SQL works again: its button did nothing in the IDE's sandboxed pages. It also survives the
  plugin being unloaded while the dialog is open, and slow connections.

## 0.2.1

- Parameters with `@Param` keep their type, so their fields complete too.

## 0.2.0

First version of MyBatisX, based on MyBatisX-R 0.5.1.

- The gutter and file icons are MybatisX's birds.
- Gutter birds also on the mapper interface name, the `<mapper>` tag and injected mapper fields,
  and for mappers without `@Mapper` (registered by `@MapperScan`).
- SQL from method names is rewritten after MybatisX: names are completed as you type from the
  entity's fields, and one action writes the declaration, its imports and the XML statement.
  `StartWith` and `EndWith` match what their names say (MybatisX has them the other way round).
- Annotated fields no longer lose their type.
- `#{…}` completes inside SQL, `property`, `column`, `refid`, `resultMap`, `collection` and statement
  ids complete, class names insert their full name, and `@Param` names are used throughout.
- A new mapper XML goes next to the XML of the same package's mappers, else into the mapper's module.
- Generated statements have the right tag and result type; `@Param` keeps the spacing and is imported.
- Code from tables imports the types it uses, maps more column types, goes into a chosen module and
  comes with a `resultMap` and column list.
- The static preview works without parameters; formatting keeps the layout.
- Fewer false reports: static calls in `${…}`, `param1`, nested `foreach` items, `@Select({…})`.
- Removed "Generate MyBatis-Plus CRUD Methods": it repeated what `BaseMapper` already has.

# Changes of MyBatisX-R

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
