//! 代码生成时各数据库的差别：列类型对应哪个 Java 类型、哪些名字要加引号。

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Dialect {
    MySql,
    Postgres,
    Oracle,
    SqlServer,
    Sqlite,
    ClickHouse,
    /// 自定义 JDBC 等：不知道引号怎么写，名字原样输出。
    #[default]
    Other,
}

impl Dialect {
    pub fn of(driver: &str) -> Self {
        match driver.to_ascii_lowercase().as_str() {
            "mysql" | "mariadb" => Self::MySql,
            "postgres" | "postgresql" => Self::Postgres,
            "oracle" => Self::Oracle,
            "sqlserver" => Self::SqlServer,
            "sqlite" => Self::Sqlite,
            "clickhouse" => Self::ClickHouse,
            _ => Self::Other,
        }
    }

    /// 连接后默认就在这个 schema 里，生成的代码不用写出来。
    pub fn default_schema(self) -> Option<&'static str> {
        match self {
            Self::Postgres => Some("public"),
            Self::SqlServer => Some("dbo"),
            _ => None,
        }
    }

    /// 不加引号时两个名字是不是同一列。
    pub fn same_name(self, a: &str, b: &str) -> bool {
        match self {
            Self::Postgres | Self::ClickHouse => a == b,
            _ => a.eq_ignore_ascii_case(b),
        }
    }

    /// 保留字、带特殊字符或大小写会被改掉的名字，返回加好引号的写法；不需要引号时为 `None`。
    pub fn quoted(self, name: &str) -> Option<String> {
        if self == Self::Other || (self.is_plain(name) && !self.is_reserved(name)) {
            return None;
        }
        Some(match self {
            Self::MySql | Self::ClickHouse => format!("`{}`", name.replace('`', "``")),
            Self::SqlServer => format!("[{}]", name.replace(']', "]]")),
            _ => format!("\"{}\"", name.replace('"', "\"\"")),
        })
    }

    fn is_plain(self, name: &str) -> bool {
        let other = |c: char| match self {
            Self::ClickHouse => false,
            _ => !c.is_ascii() && c.is_alphanumeric(),
        };
        // PostgreSQL 把没加引号的名字转成小写，Oracle 转成大写。
        let letter = |c: char| match self {
            Self::Postgres => c.is_ascii_lowercase(),
            Self::Oracle => c.is_ascii_uppercase(),
            _ => c.is_ascii_alphabetic(),
        };
        let mark = |c: char| match self {
            Self::ClickHouse => false,
            Self::Oracle | Self::SqlServer => matches!(c, '$' | '#'),
            _ => c == '$',
        };
        name.chars().enumerate().all(|(i, c)| {
            letter(c)
                || other(c)
                || (c == '_' && (i > 0 || self != Self::Oracle))
                || (i > 0 && (c.is_ascii_digit() || mark(c)))
        })
    }

    fn is_reserved(self, name: &str) -> bool {
        let words = match self {
            Self::MySql => MYSQL,
            Self::Postgres => POSTGRES,
            Self::Oracle => ORACLE,
            Self::SqlServer => SQL_SERVER,
            Self::Sqlite | Self::ClickHouse => SQLITE,
            Self::Other => "",
        };
        let name = name.to_ascii_uppercase();
        words.split_whitespace().any(|word| word == name)
    }

    /// 列类型对应的 Java 类型，全限定名；`byte[]` 除外。
    pub fn java_type(self, db: &str) -> &'static str {
        let ty = db.trim().to_ascii_lowercase();
        if self == Self::ClickHouse {
            return clickhouse_type(&ty);
        }
        // `timestamp(6) without time zone`、`int unsigned` 只看第一个词。
        let name = ty
            .split(|c: char| c == '(' || c.is_whitespace())
            .next()
            .unwrap_or("");
        let one = ty.contains("(1)");
        // Oracle 的 `with local time zone` 读出来就是会话时区的时间，不带时区。
        let zoned = ty.contains("with time zone") || name.ends_with("tz");
        match (self, name) {
            // Oracle 的 DATE 带时分秒，用 LocalDate 会在更新时把时间清零。
            (Self::Oracle, "date") => LOCAL_DATE_TIME,
            (Self::Oracle, "long") if ty.starts_with("long raw") => BYTES,
            // SQL Server 的 timestamp 是行版本号，不是时间。
            (Self::SqlServer, "timestamp" | "rowversion") => BYTES,
            // PostgreSQL 不告诉 bit 的长度，只有 `bit(1)` 能按布尔读。
            (Self::Postgres, "bit") => STRING,
            // SQLite 的整数都是 64 位，按 int 读会悄悄截断。
            (Self::Sqlite, "integer" | "int") => LONG,
            // 超过 int 上限的值用 Integer 读会报错。
            (Self::MySql, "int" | "integer") if ty.contains("unsigned") => LONG,
            (Self::MySql, "bit") if !one => LONG,
            (_, "tinyint") if one => BOOLEAN,
            (_, "bit") if one || !ty.contains('(') => BOOLEAN,
            (_, "bit") => BYTES,
            (_, "bool" | "boolean") => BOOLEAN,
            (_, "bigint" | "int8" | "bigserial" | "serial8") => LONG,
            (
                _,
                "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "int2" | "int4"
                | "serial" | "smallserial" | "serial4" | "year",
            ) => "java.lang.Integer",
            (_, "decimal" | "numeric" | "number" | "money" | "smallmoney") => BIG_DECIMAL,
            (
                _,
                "double" | "float" | "float4" | "float8" | "real" | "binary_double"
                | "binary_float",
            ) => DOUBLE,
            (_, "date") => LOCAL_DATE,
            (_, "time" | "timetz") if zoned => "java.time.OffsetTime",
            (_, "time") => "java.time.LocalTime",
            // PostgreSQL 驱动不肯把带时区的时间转成 LocalDateTime。
            (_, "datetimeoffset") => OFFSET_DATE_TIME,
            (_, "timestamp" | "timestamptz") if zoned => OFFSET_DATE_TIME,
            (_, "datetime" | "datetime2" | "smalldatetime" | "timestamp") => LOCAL_DATE_TIME,
            (
                _,
                "blob" | "tinyblob" | "mediumblob" | "longblob" | "binary" | "varbinary" | "bytea"
                | "image" | "raw",
            ) => BYTES,
            _ => STRING,
        }
    }
}

const STRING: &str = "java.lang.String";
const BOOLEAN: &str = "java.lang.Boolean";
const LONG: &str = "java.lang.Long";
const DOUBLE: &str = "java.lang.Double";
const BIG_DECIMAL: &str = "java.math.BigDecimal";
const LOCAL_DATE: &str = "java.time.LocalDate";
const LOCAL_DATE_TIME: &str = "java.time.LocalDateTime";
const OFFSET_DATE_TIME: &str = "java.time.OffsetDateTime";
const BYTES: &str = "byte[]";

/// ClickHouse 的 `Int8` 是 8 位，和别的数据库的 `int8`（8 字节）同名不同义。
fn clickhouse_type(ty: &str) -> &'static str {
    let mut ty = ty;
    while let Some(inner) = ["nullable(", "lowcardinality("]
        .iter()
        .find_map(|wrapper| ty.strip_prefix(wrapper)?.strip_suffix(')'))
    {
        ty = inner.trim();
    }
    match ty.split('(').next().unwrap_or("").trim() {
        "bool" => BOOLEAN,
        "int8" | "int16" | "int32" | "uint8" | "uint16" => "java.lang.Integer",
        "int64" | "uint32" => LONG,
        "uint64" | "int128" | "uint128" | "int256" | "uint256" => "java.math.BigInteger",
        "decimal" | "decimal32" | "decimal64" | "decimal128" | "decimal256" => BIG_DECIMAL,
        "float32" | "float64" => DOUBLE,
        "date" | "date32" => LOCAL_DATE,
        "datetime" | "datetime64" => LOCAL_DATE_TIME,
        _ => STRING,
    }
}

const MYSQL: &str = "ACCESSIBLE ADD ALL ALTER ANALYZE AND AS ASC ASENSITIVE BEFORE BETWEEN BIGINT \
    BINARY BLOB BOTH BY CALL CASCADE CASE CHANGE CHAR CHARACTER CHECK COLLATE COLUMN CONDITION \
    CONSTRAINT CONTINUE CONVERT CREATE CROSS CUBE CUME_DIST CURRENT_DATE CURRENT_TIME \
    CURRENT_TIMESTAMP CURRENT_USER CURSOR DATABASE DATABASES DAY_HOUR DAY_MICROSECOND DAY_MINUTE \
    DAY_SECOND DEC DECIMAL DECLARE DEFAULT DELAYED DELETE DENSE_RANK DESC DESCRIBE DETERMINISTIC \
    DISTINCT DISTINCTROW DIV DOUBLE DROP DUAL EACH ELSE ELSEIF EMPTY ENCLOSED ESCAPED EXCEPT \
    EXISTS EXIT EXPLAIN FALSE FETCH FIRST_VALUE FLOAT FLOAT4 FLOAT8 FOR FORCE FOREIGN FROM \
    FULLTEXT FUNCTION GENERATED GET GRANT GROUP GROUPING GROUPS HAVING HIGH_PRIORITY \
    HOUR_MICROSECOND HOUR_MINUTE HOUR_SECOND IF IGNORE IN INDEX INFILE INNER INOUT INSENSITIVE \
    INSERT INT INT1 INT2 INT3 INT4 INT8 INTEGER INTERSECT INTERVAL INTO IO_AFTER_GTIDS \
    IO_BEFORE_GTIDS IS ITERATE JOIN JSON_TABLE KEY KEYS KILL LAG LAST_VALUE LATERAL LEAD LEADING \
    LEAVE LEFT LIKE LIMIT LINEAR LINES LOAD LOCALTIME LOCALTIMESTAMP LOCK LONG LONGBLOB LONGTEXT \
    LOOP LOW_PRIORITY MASTER_BIND MASTER_SSL_VERIFY_SERVER_CERT MATCH MAXVALUE MEDIUMBLOB \
    MEDIUMINT MEDIUMTEXT MIDDLEINT MINUTE_MICROSECOND MINUTE_SECOND MOD MODIFIES NATURAL NOT \
    NO_WRITE_TO_BINLOG NTH_VALUE NTILE NULL NUMERIC OF ON OPTIMIZE OPTIMIZER_COSTS OPTION \
    OPTIONALLY OR ORDER OUT OUTER OUTFILE OVER PARTITION PERCENT_RANK PRECISION PRIMARY PROCEDURE \
    PURGE RANGE RANK READ READS READ_WRITE REAL RECURSIVE REFERENCES REGEXP RELEASE RENAME REPEAT \
    REPLACE REQUIRE RESIGNAL RESTRICT RETURN REVOKE RIGHT RLIKE ROW ROWS ROW_NUMBER SCHEMA \
    SCHEMAS SECOND_MICROSECOND SELECT SENSITIVE SEPARATOR SET SHOW SIGNAL SMALLINT SPATIAL \
    SPECIFIC SQL SQLEXCEPTION SQLSTATE SQLWARNING SQL_BIG_RESULT SQL_CALC_FOUND_ROWS \
    SQL_SMALL_RESULT SSL STARTING STORED STRAIGHT_JOIN SYSTEM TABLE TERMINATED THEN TINYBLOB \
    TINYINT TINYTEXT TO TRAILING TRIGGER TRUE UNDO UNION UNIQUE UNLOCK UNSIGNED UPDATE USAGE USE \
    USING UTC_DATE UTC_TIME UTC_TIMESTAMP VALUES VARBINARY VARCHAR VARCHARACTER VARYING VIRTUAL \
    WHEN WHERE WHILE WINDOW WITH WRITE XOR YEAR_MONTH ZEROFILL";

const POSTGRES: &str = "ALL ANALYSE ANALYZE AND ANY ARRAY AS ASC ASYMMETRIC AUTHORIZATION BINARY \
    BOTH CASE CAST CHECK COLLATE COLLATION COLUMN CONCURRENTLY CONSTRAINT CREATE CROSS \
    CURRENT_CATALOG CURRENT_DATE CURRENT_ROLE CURRENT_SCHEMA CURRENT_TIME CURRENT_TIMESTAMP \
    CURRENT_USER DEFAULT DEFERRABLE DESC DISTINCT DO ELSE END EXCEPT FALSE FETCH FOR FOREIGN \
    FREEZE FROM FULL GRANT GROUP HAVING ILIKE IN INITIALLY INNER INTERSECT INTO IS ISNULL JOIN \
    LATERAL LEADING LEFT LIKE LIMIT LOCALTIME LOCALTIMESTAMP NATURAL NOT NOTNULL NULL OFFSET ON \
    ONLY OR ORDER OUTER OVERLAPS PLACING PRIMARY REFERENCES RETURNING RIGHT SELECT SESSION_USER \
    SIMILAR SOME SYMMETRIC TABLE TABLESAMPLE THEN TO TRAILING TRUE UNION UNIQUE USER USING \
    VARIADIC VERBOSE WHEN WHERE WINDOW WITH";

const ORACLE: &str = "ACCESS ADD ALL ALTER AND ANY AS ASC AUDIT BETWEEN BY CHAR CHECK CLUSTER \
    COLUMN COLUMN_VALUE COMMENT COMPRESS CONNECT CREATE CURRENT DATE DECIMAL DEFAULT DELETE DESC \
    DISTINCT DROP ELSE EXCLUSIVE EXISTS FILE FLOAT FOR FROM GRANT GROUP HAVING IDENTIFIED \
    IMMEDIATE IN INCREMENT INDEX INITIAL INSERT INTEGER INTERSECT INTO IS LEVEL LIKE LOCK LONG \
    MAXEXTENTS MINUS MLSLABEL MODE MODIFY NESTED_TABLE_ID NOAUDIT NOCOMPRESS NOT NOWAIT NULL \
    NUMBER OF OFFLINE ON ONLINE OPTION OR ORDER PCTFREE PRIOR PUBLIC RAW RENAME RESOURCE REVOKE \
    ROW ROWID ROWNUM ROWS SELECT SESSION SET SHARE SIZE SMALLINT START SUCCESSFUL SYNONYM SYSDATE \
    TABLE THEN TO TRIGGER UID UNION UNIQUE UPDATE USER VALIDATE VALUES VARCHAR VARCHAR2 VIEW \
    WHENEVER WHERE WITH";

const SQL_SERVER: &str = "ADD ALL ALTER AND ANY AS ASC AUTHORIZATION BACKUP BEGIN BETWEEN BREAK \
    BROWSE BULK BY CASCADE CASE CHECK CHECKPOINT CLOSE CLUSTERED COALESCE COLLATE COLUMN COMMIT \
    COMPUTE CONSTRAINT CONTAINS CONTAINSTABLE CONTINUE CONVERT CREATE CROSS CURRENT CURRENT_DATE \
    CURRENT_TIME CURRENT_TIMESTAMP CURRENT_USER CURSOR DATABASE DBCC DEALLOCATE DECLARE DEFAULT \
    DELETE DENY DESC DISK DISTINCT DISTRIBUTED DOUBLE DROP DUMP ELSE END ERRLVL ESCAPE EXCEPT \
    EXEC EXECUTE EXISTS EXIT EXTERNAL FETCH FILE FILLFACTOR FOR FOREIGN FREETEXT FREETEXTTABLE \
    FROM FULL FUNCTION GOTO GRANT GROUP HAVING HOLDLOCK IDENTITY IDENTITYCOL IDENTITY_INSERT IF \
    IN INDEX INNER INSERT INTERSECT INTO IS JOIN KEY KILL LEFT LIKE LINENO LOAD MERGE NATIONAL \
    NOCHECK NONCLUSTERED NOT NULL NULLIF OF OFF OFFSETS ON OPEN OPENDATASOURCE OPENQUERY \
    OPENROWSET OPENXML OPTION OR ORDER OUTER OVER PERCENT PIVOT PLAN PRECISION PRIMARY PRINT PROC \
    PROCEDURE PUBLIC RAISERROR READ READTEXT RECONFIGURE REFERENCES REPLICATION RESTORE RESTRICT \
    RETURN REVERT REVOKE RIGHT ROLLBACK ROWCOUNT ROWGUIDCOL RULE SAVE SCHEMA SECURITYAUDIT SELECT \
    SESSION_USER SET SETUSER SHUTDOWN SOME STATISTICS SYSTEM_USER TABLE TABLESAMPLE TEXTSIZE THEN \
    TO TOP TRAN TRANSACTION TRIGGER TRUNCATE TRY_CONVERT TSEQUAL UNION UNIQUE UNPIVOT UPDATE \
    UPDATETEXT USE USER VALUES VARYING VIEW WAITFOR WHEN WHERE WHILE WITH WITHIN WRITETEXT";

const SQLITE: &str = "ADD ALL ALTER AND AS AUTOINCREMENT BETWEEN CASE CHECK COLLATE COMMIT \
    CONSTRAINT CREATE DEFAULT DEFERRABLE DELETE DISTINCT DROP ELSE ESCAPE EXCEPT EXISTS FOREIGN \
    FROM GROUP HAVING IF IN INDEX INSERT INTERSECT INTO IS ISNULL JOIN LIMIT NOT NOTNULL NULL ON \
    OR ORDER PRIMARY REFERENCES SELECT SET TABLE THEN TO TRANSACTION UNION UNIQUE UPDATE USING \
    VALUES WHEN WHERE";
