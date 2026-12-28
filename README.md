# MyBatisX for OpenIDEA

IntelliJ's MybatisX, brought to OpenIDEA: the same birds, the same workflow. [中文说明](README_zh.md)

Based on [MyBatisX-R](https://github.com/iSaddam/OpenIdea-MybatisX) (Apache-2.0). The icons, the
method-name rules and the test samples come from [MybatisX](https://github.com/baomidou/MybatisX)
(Apache-2.0). Not affiliated with either project's authors.

Install either this plugin or MyBatisX-R, not both: they do the same things, so icons, completions and
inspections would appear twice. What differs here: MybatisX's icons and method-name rules checked against its
own samples, wrappers written as arguments and `service.lambdaQuery()` chains, and a panel tried on a project
with several hundred mappers.

- **Birds in the gutter** lead between mapper methods, interfaces and injected mapper fields and
  their XML statements.
- **Ctrl+click in the XML** goes from `refid`, `resultMap`, `extends` and `select` to their definition, and from
  a `<sql>` or `<resultMap>` id back to its uses.
- **SQL from method names**: type `selectByIdAndAgeAfter` in a mapper, completed from the entity's
  fields, then press `Alt+Enter` to write the declaration, its imports and the XML statement.
- **From MyBatisX-R**: XML completion and inspections, `@Param` generation, rename, SQL
  formatting, code generation from tables, SQL log restoration, dynamic SQL and Wrapper previews.

`StartWith` and `EndWith` match what their names say; MybatisX has them the other way round.
Updates and deletes without a condition are not generated. With `@TableLogic`, queries skip deleted rows and
deletes become updates. Parameters you already declared are matched by name, then by type, then in order.
Without MyBatis-Plus, collections, arrays, maps and other classes of the project are not columns. When the
`resultMap` lists at least half of the fields, only those count, plus fields named like their column that the
XML uses elsewhere.

Not done yet: the advanced dialog of the method-name action, Kotlin mappers, choosing batch SQL by
database dialect.

Needs OpenIDEA 0.1.63 or later. Older versions get 0.3.13 from the marketplace.

## Screenshots

Bird icons lead from a mapper method to its SQL in the XML, and back:

![A mapper interface next to its XML, with bird icons beside the methods and the statements](screenshots/navigation.webp)

The method name writes the SQL. Every part is completed from the entity's fields:

![The completions of selectByPrice, next to the statement generated from selectByTitleContainingAndStockGreaterThan](screenshots/method-names.webp)

Run a query from the XML. The preview shows the final SQL while you fill in the parameters:

![The Run MyBatis SQL dialog with two parameters and the resulting SQL](screenshots/run-sql.webp)

Code from a table, with a preview before anything is written. The packages come from the project's own mappers. A
table that already has an entity, in whatever package or module, only gets the fields it lacks, and a mapper, service or
controller that exists is used where it is:

![The CodeGen tab with a table chosen and the preview of the entity](screenshots/code-generation.webp)

SQL from the log:

![The SQL Log tab with a select, an update and an insert restored from log lines](screenshots/sql-log.webp)

## Permissions

The plugin has no network, process or file system access outside the project. Reading the project,
reading and editing the open file, and its own storage are required. The rest is optional and asked for
when you install it:

| Permission | Used for |
| --- | --- |
| `project.write` | Writing mapper XML and generated code. Existing files are not overwritten, also when a mapper XML has another namespace or a syntax error: you are told what to fix. An existing entity only gets the fields it lacks. |
| `database.sources` | Adding a data source from a configuration file such as `application-dev.yml` when you click Connect or Run SQL. Production and staging profiles are not used: names containing `prod` (but not business names such as `product-service`) or starting or ending with `prd`, and `uat`, `pre`, `pro`, `stg`, `stage`, `staging`, `online`, `live`, `release`, `gray`, `formal`, `official`, `shengchan`, `zhengshi`, `yufa`, with or without a number (`prod1`), also in folder names such as `resources-online` and `deploy/online`. Base files are read to find out which profile they activate: when that is production, none of the base files in the folder and its `config/` is used. In a file with several profiles only the parts for production and for a cloud platform are left out. Passwords go to the IDE's secure storage and are only used for the server they were saved for: a changed address, user or connection setting makes a new data source without the old password. A password you typed in the IDE is kept until the one in the file changes; to notice that, the plugin keeps a 4-character check value, not the password. |
| `database.schema` | Listing schemas, tables and columns for code generation. |
| `database.query` | Running a statement when you click Run. Only a single read-only `SELECT` / `WITH` is accepted; writes, and known functions that write such as `setval`, are refused. A function you wrote yourself is not recognized: use a read-only account when that matters. Generating code from a table also reads from the database catalog whether the key is generated (`auto_increment`, identity); without this permission, the entities and the `id-type` of the project decide. |
| `run.output`, `clipboard`, `clipboard.read` | Showing and copying SQL, and reading a log you copied when you ask for it. |

## Build

Load the folder from **Settings › Plugins** as a development plugin after building it:

```sh
cargo test
openidea-plugin build .
```
