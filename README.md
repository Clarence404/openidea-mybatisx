# MyBatisX

IntelliJ's MybatisX, brought to OpenIDEA: the same birds, the same workflow. [中文说明](README_zh.md)

Based on [MyBatisX-R](https://github.com/iSaddam/OpenIdea-MybatisX) (Apache-2.0). The icons, the
method-name rules and the test samples come from [MybatisX](https://github.com/baomidou/MybatisX)
(Apache-2.0). Not affiliated with either project's authors.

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

```sh
cargo test
openidea-plugin build .
```
