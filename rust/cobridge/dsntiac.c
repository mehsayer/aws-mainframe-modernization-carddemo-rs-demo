/* DSNTIAC: Db2's message formatting routine for CICS programs, CALLed by the DB2 module's CSDB2RPY with
   (DFHEIBLK, DFHCOMMAREA, SQLCA, message area, record length). The bridge sets dsntiac_entry when it starts
   (cobridge::sql), which formats the message (db2::dsntiac). The record length is read as a fullword, as IBM
   documents it. Without the bridge the return code is 20, Db2's "module could not be loaded". */
typedef int (*dsntiac_fn)(const unsigned char *sqlca, unsigned char *area, const unsigned char *lrecl);
dsntiac_fn dsntiac_entry = 0;

int DSNTIAC(void *eib, void *commarea, unsigned char *sqlca, unsigned char *area, unsigned char *lrecl)
{
    (void)eib;
    (void)commarea;
    return dsntiac_entry ? dsntiac_entry(sqlca, area, lrecl) : 20;
}
