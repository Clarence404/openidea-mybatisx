# Changelog

## 0.3.17

Large projects

- The panel lists every mapper. It used to stop at 500.
- The names are there first, and you can search them at once. Methods follow in the background in small steps, so completion and navigation keep working in the meantime. The mapper you open is read first.
- A line above the list says how many files have been read, and that a search by method may miss some until it is done.
- After 5,000 files the reading stops, and **Read more** reads the next 5,000. Every mapper is still in the list, and one you open is read at once.
- The list draws 200 mappers and more as you scroll. Issues are shown 200 at a time, with a button for more.

## 0.3.16

- Mappers in the panel can be folded. The list starts folded, a click opens a mapper and another click folds it, several can be open, and **Collapse all** folds them at once. Before, the chosen mapper was always open.
- Choosing a mapper shows an overview with its files, so a mapper without methods of its own can be opened too.
- The search in the panel looks at names: mappers, methods and XML statements. It also counted the package, so `subsc` listed every mapper in a package called `subscription`. Names that start with what you type come first, and what was found is highlighted.
- With a dot, the search looks at full names: `api.subscription` finds a package, and `UserMapper.selectById` or a statement id copied from the log finds the method.
- A mapper that is listed because of a method shows that method below it.
- Dynamic SQL searches in the same way, and shows the mapper next to each statement.

## 0.3.15

Code generation follows the project

- New entities go into the package the project already uses, such as `domain` or `bean.model`, read from its mappers. Before, it was always `entity`. A new **Entity package** field shows it and can be changed. When all entities are in a module of their own, such as `xx-api`, new ones go there too.
- A table that already has an entity gets no second one, whatever package or module the entity is in: it only gets the fields it lacks. The mapper's `BaseMapper<...>` and `@TableName` tell which one it is.
- A mapper, service or controller the module already has in another package, such as `controller.admin`, is used where it is. A second one of the same name kept Spring from starting.
- The mapper XML for an existing entity uses the names of its properties. With a renamed property, MyBatis did not start.
- In a project with a single module, the base package is filled in from its mappers.
- Templates have a new variable, `{{entityPackage}}`. Templates you saved before follow it as well.
- Searching the marketplace for `mybatis-x` or `mybatis x` finds the plugin too.

## 0.3.14

- The plugin's page has an introduction with screenshots, in English or Chinese to match the language of the IDE.
- Run SQL shows the final SQL while you fill in the parameters. Before, the preview was the XML with its tags. When a value does not fit its type, the reason is shown there, before you run anything.
- The results show the SQL without the empty lines that tags such as `<if>` leave behind.
- Code in the panel and the dialogs is no longer shown in SimSun on a Chinese Windows.
- What's New no longer breaks lines in the middle of a sentence.
- Needs OpenIDEA 0.1.63 or later. Older versions stay on 0.3.13.

## 0.3.13

Faster

- Ctrl+click inside the SQL of a mapper no longer waits for seconds. A file of 300 lines took 2.5 to 4.6 s, and one with well over a thousand lines ran into the timeout.
- In big projects, going from a `<sql>` or `<resultMap>` id back to its uses works on the first click. With several uses, the list names the statement each one is in.
- The panel no longer stays on "Reading mappers" in projects with many long mappers. Lists of statements and wrappers show at most 200 rows and say how many more there are.
- Formatting a very long line of SQL takes time in proportion to its length.

Code generation

- For methods with annotations such as `@MapKey` or `@DS`, the generated `resultType` no longer contains the annotation, which kept the application from starting.
- Methods MyBatis-Plus provides get no empty statement when they are declared again to add an annotation. Such a statement made updates do nothing, without an error.
- Generate SQL Statement can write to an existing XML again (0.3.12 failed with a path error) and only acts on the method at the caret: a statement in another XML is opened, and for an SQL annotation or a MyBatis-Plus method it says why none is needed.
- Without MyBatis-Plus, fields that are no columns, such as related objects, collections and query conditions, stay out of the SQL.
- Method parameters are matched by name and type, not only by position.
- Whether a key is auto-increment comes from the database, otherwise from what the project already does, instead of always writing `IdType.AUTO`.

Editor

- In `.sql` files and annotation SQL, tables and columns are no longer pushed down by fixed keywords such as `DELETE FROM`.
- Completing a class in `resultType`, `type` and the like puts the right class first; `namespace` lists mappers first.
- Inspections only report methods that really lack SQL. Methods MyBatis-Plus provides, generic parent interfaces, an XML of the same name in another module, `${@Class@CONST}` and `${ew.getCustomSqlSegment}` are no longer reported.
- The namespace of an XML offers no rename any more: it could only change the XML and cut the mapper off. Renaming the interface still changes the XML.
- Format SQL no longer indents scripts deeper and deeper after a multi-row `INSERT` or a `CREATE TABLE`.

Running SQL and data sources

- Running again reuses the connection: the Database window does not open each time, and a password you typed is kept.
- The windows for parameters and results stay open while you switch to another program.
- More production configurations are left out: production activated in another base file or in `config/`, a file that starts with a byte order mark, folders such as `resources-online` or `deploy/online`, and parts for a cloud platform. Names such as `formal`, `shengchan` and `zhengshi` are recognized too.
- A password only goes to its own server: each source in a list uses its own, and an empty `password:` in the development file means no password.
- Run in Dynamic SQL always uses the parameters now in the form.

Commands

- Previewing a statement and restoring a copied log show their result in the panel, including what could not be restored and why. The clipboard is no longer overwritten; use Copy.
- A command that lacks a permission names it and opens the permission page, instead of doing nothing.

## 0.3.12

Code generation

- SQL from a method name uses the parameter names and the return type the method declares. When they do not fit, it says what is needed instead of writing SQL that cannot run.
- `@TableLogic`: queries skip deleted rows and deletes become updates.
- Generated Java compiles for keywords, names that start with a digit and any comment. Types and reserved words follow the database. Without Lombok, entities get getters and setters.
- Merging into an existing entity only inserts the missing fields, recognizes renamed and inherited ones, and refuses the entity of another table.
- Generated mapper XML no longer stops MyBatis at startup (order of ids, duplicate ids, a second XML).
- Composite keys get no `@TableId`: MyBatis-Plus supports one key column, and `deleteById` would delete too much.
- `BaseMapperX`, `BaseMapperPlus` and other base mappers are understood.

Editor

- Go to definition for `refid`, `resultMap`, `extends` and `select`, also in other mappers. On a `<sql>` or `<resultMap>` id it goes back to where the id is used.
- Inspections read every XML of a mapper and its parent interfaces. Nested `select=` queries, inherited methods, PageHelper's `_COUNT`, MapStruct and Spring Data interfaces are no longer reported.
- Comparing a number with `''` is found in query objects and at every place in a condition.
- Renaming a statement updates every `select="..."`; renaming the interface updates the XML.
- Same-named mappers and entities resolve through imports and packages.
- Large XML files are much faster: highlighting 300 KB took 1 s and takes 7 ms.

SQL

- Dynamic SQL gives the SQL MyBatis gives for `<trim>`, `<where>`, `<set>` and `<foreach>`, and supports `<bind>`, `<selectKey>` and more methods in conditions.
- Wrapper SQL keeps nested conditions, reads parent classes, shows logical deletion, and lists what it did not understand.
- SQL logs: every row of a batch, no mixing between threads, and the formats of p6spy, MyBatis-Plus, Hibernate, Druid and log4jdbc.
- Formatting leaves strings, quoted names, comments and aliases alone.

Data sources

- Every named data source of a file is offered, such as `application-dev.yml · slave`.
- Encrypted passwords (`ENC(...)`) count as missing and no longer replace the one you typed.
- A refused login is sent once. Errors no longer show a JDBC URL.
- `sslmode=verify-full` and similar settings are applied. A server with a self-signed certificate may stop connecting.
- In a file with several profiles, only the production part is left out.
- The read-only check covers more ways to hide a write.

Panel

- A slow answer no longer covers the tab you moved to or shows up under another statement or table.
- Generate only writes what you previewed.
- Saving a template keeps unsaved edits in the others.
- `XxxDao` mappers are listed. The panel says when project files changed since it was read.

## 0.3.11

- Typing full-width punctuation (`，` `；`) in a Java file no longer crashes the plugin.
- Generating never replaces a mapper XML you wrote. When its namespace does not match the interface, or it has a syntax error, you are told what to fix and no file is changed. It used to be replaced with a new one.
- Security: the read-only check covers more ways to hide a write in a query: backslashes in MySQL's double quotes, lone carriage returns, non-ASCII names before `$$`, SQL Server statements without a semicolon, and functions such as `setval` and `dblink_exec`.
- More production and staging configurations are recognized: `prod1`, `hcprod`, `online`, `pre`, `stg` and others, profiles in `.properties` documents and lists, and data sources named after them. Only the part of the path inside the project counts.
- `${name}` in a configuration file uses the property of that name in the same file before its default.
- A query runs on the data source shown in the panel, also after a refresh. When the configuration file points to another server, connect again first.
- Renaming a `#{user.name}` no longer changes `#{user.id}` and other placeholders.
- SQL from method names no longer takes the column of an `<association>` or `<collection>` for the entity's own.
- Dynamic SQL understands `!`, `&&`, `||`, negative numbers and escaped `&gt;=` in `test`, and stops at a null guard. A symbol it does not know is an error; it used to be skipped, which could turn a condition around.

## 0.3.10

- Security: a saved database password stays with the server it was saved for. When the address, port, database, user or any other connection setting in a configuration file changed and the file no longer had a password, the password saved for the old server was sent to the new one. A changed target is now a new data source, and the old one is removed together with its password. A password you typed in the IDE is asked for again after such a change, and once after this update.

## 0.3.9

- First release on the marketplace, as MyBatisX for OpenIDEA.

## 0.3.8

- The data sources in the project's configuration files, such as `application-dev.yml`, are listed before they were ever connected. Production profiles are still left out.

## 0.3.7

- Code generation: search the schemas and tables by typing a name or a comment. No table is chosen until you choose one, and a refresh keeps your choice.

## 0.3.6

- An open panel follows a change of language within a few seconds. It used to keep the language it was opened with.
- Generate stays off after a refresh until the files are previewed again.

## 0.3.4

- Everything follows the language of OpenIDEA. Errors, notifications, inspections, the Run SQL dialog, the results and the settings were only in Chinese; they are now in English unless the IDE is in Chinese.
- Comments in generated code follow the language too. Templates you saved are kept.
- Choosing a module is asked for in a plain note instead of a red one.

## 0.3.3

- Running SQL from the panel only accepts a single query. An UPDATE or DELETE from a pasted log used to run at once; it now opens in the Query Console.
- Wrapper SQL reads wrappers written as an argument (`selectList(new LambdaQueryWrapper<>()…)`), which lost their conditions, and `service.lambdaQuery()…list()`, which was not found. It covers the whole project instead of 80 files.
- Dynamic SQL fills in the fields of object parameters, so a statement renders without a missing parameter.
- Code generation: choose a module and its packages and XML directory are filled in from its mappers; mapper packages other than `mapper`; preview before generating.
- Looking for mapper XML at startup no longer runs out of time with several large projects open.
- A panel that cannot load offers a retry instead of loading forever.

## 0.3.2

- Code generation shows which data source is not connected and connects it with a button, instead of an error over the form.

## 0.3.1

- The panel loads in large projects: it looked for the XML of each mapper with a search of its own and was stopped after 5 seconds.
- The file birds appear at once when a project opens.
- No more crash in the panel when a `${…}` stands near Chinese text.

## 0.3.0

- File icons follow the content, as in MybatisX: XML whose root is `<mapper>`, whatever it is called.
- Run SQL preselects parameter types from the mapper method, and an empty value is NULL.
- PostgreSQL strings are written `E'…'` only when they hold a backslash.

## 0.2.2

- Run SQL works again: its button did nothing in the IDE's sandboxed pages. It also survives the plugin being unloaded while the dialog is open, and slow connections.

## 0.2.1

- Parameters with `@Param` keep their type, so their fields complete too.

## 0.2.0

First version of MyBatisX, based on MyBatisX-R 0.5.1.

- The gutter and file icons are MybatisX's birds.
- Gutter birds also on the mapper interface name, the `<mapper>` tag and injected mapper fields, and for mappers without `@Mapper` (registered by `@MapperScan`).
- SQL from method names is rewritten after MybatisX: names are completed as you type from the entity's fields, and one action writes the declaration, its imports and the XML statement. `StartWith` and `EndWith` match what their names say (MybatisX has them the other way round).
- Annotated fields no longer lose their type.
- `#{…}` completes inside SQL, `property`, `column`, `refid`, `resultMap`, `collection` and statement ids complete, class names insert their full name, and `@Param` names are used throughout.
- A new mapper XML goes next to the XML of the same package's mappers, else into the mapper's module.
- Generated statements have the right tag and result type; `@Param` keeps the spacing and is imported.
- Code from tables imports the types it uses, maps more column types, goes into a chosen module and comes with a `resultMap` and column list.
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
