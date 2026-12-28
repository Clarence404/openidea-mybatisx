The MybatisX workflow from IntelliJ IDEA, now in OpenIDEA. For projects that use MyBatis or MyBatis-Plus.

### Jump between mapper and XML

- **Birds in the gutter** lead from a mapper method to its SQL and back, and from an injected mapper to its interface.
- **Ctrl+click in the XML** (⌘ on a Mac) goes to what a `refid`, `resultMap`, class name, property or `#{parameter}` stands for. On the id of an `<sql>` or `<resultMap>` it lists the places that use it.
- **Rename** a mapper, a method or an id, and the Java code and the XML change together.

### Let the method name write the SQL

Type `selectByStatusAndAmountGreaterThan` in a mapper. Every part is completed from the fields of the entity. Press `Alt+Enter`, and the declaration, its imports and the XML statement are written for you. `count`, `update`, `delete` and `insertBatch` work the same way.

### Run a query from the XML

Click ▶ next to a `<select>`, choose a connection from your `application-dev.yml` and fill in the parameters. You see the final SQL while you type, and then the rows it returns. Only read-only queries are run, and production configurations are left out.

### Also included

- **Code from tables**: entity, mapper, XML, service and controller, in the packages your project already uses. You see a preview first, and files you already have are not overwritten.
- **SQL from the log**: paste `Preparing:` and `Parameters:` lines and get SQL you can copy or run. Hibernate, p6spy and Druid logs work too.
- **Completion and checks in the XML**: tables, columns, properties, parameters and class names. Methods without SQL and unknown parameters are marked.
- **Previews** of dynamic SQL and of MyBatis-Plus wrappers, SQL formatting, `@Param` annotations, and code templates you can change.

### Where to start

Open a mapper interface: the birds appear once the project has been indexed. The panel is behind the bird in the left tool bar, and the other commands are in the editor's context menu.

Install either this plugin or MyBatisX-R, not both, or every icon appears twice.

---

[Documentation and source](https://github.com/Clarence404/openidea-mybatisx) · [Report a problem](https://github.com/Clarence404/openidea-mybatisx/issues)

Based on [MyBatisX-R](https://github.com/iSaddam/OpenIdea-MybatisX) by iSaddam. The icons and the rules for method names come from [MybatisX](https://github.com/baomidou/MybatisX), also spelled MyBatis-X or MyBatis X. This plugin is not affiliated with either project.
