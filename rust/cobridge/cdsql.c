/* CDSQL: the call every EXEC SQL statement of the DB2 module becomes (cicsprep.py, like the DB2 precompiler's
   CALL 'DSNHLI'). The bridge sets cdsql_entry when it starts (cobridge::sql); the statement, its host variables and
   the SQLCA are read there through libcob's parameter API. The return value becomes RETURN-CODE. */
typedef int (*cdsql_fn)(void);
cdsql_fn cdsql_entry = 0;

int CDSQL(void)
{
    return cdsql_entry ? cdsql_entry() : 0;
}
