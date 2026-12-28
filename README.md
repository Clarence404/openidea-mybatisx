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
- **SQL from method names**: type `selectByIdAndAgeAfter` in a mapper, completed from the entity's
  fields, then press `Alt+Enter` to write the declaration, its imports and the XML statement.
- **From MyBatisX-R**: XML completion and inspections, `@Param` generation, rename, SQL
  formatting, code generation from tables, SQL log restoration, dynamic SQL and Wrapper previews.

`StartWith` and `EndWith` match what their names say; MybatisX has them the other way round.
Updates and deletes without a condition are not generated.

Not done yet: the advanced dialog of the method-name action, Kotlin mappers, choosing batch SQL by
database dialect.

## Permissions

The plugin has no network, process or file system access outside the project. Reading the project,
reading and editing the open file, and its own storage are required. The rest is optional and asked for
when you install it:

| Permission | Used for |
| --- | --- |
| `project.write` | Writing mapper XML and generated code. Existing files are not overwritten; an existing entity only gets the fields it lacks. |
| `database.sources` | Adding a data source from a configuration file such as `application-dev.yml` when you click Connect or Run SQL. Production profiles (`prod`, `production`, `prd`, `release`, `uat`) are never read. Passwords go to the IDE's secure storage and are only used for the server they were saved for: a changed address, user or connection setting makes a new data source without the old password. |
| `database.schema` | Listing schemas, tables and columns for code generation. |
| `database.query` | Running a statement when you click Run. Only a single read-only `SELECT` / `WITH` is accepted; writes are refused. |
| `run.output`, `clipboard`, `clipboard.read` | Showing and copying SQL, and reading a log you copied when you ask for it. |

## Build

Load the folder from **Settings › Plugins** as a development plugin after building it:

```sh
cargo test
openidea-plugin build .
```
