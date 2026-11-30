/* sk33p_engine.h: a small C ABI over SkeeptoEngine's C++ tApi.
 *
 * The engine keeps its workbook container in process-wide singletons, so there
 * is one open workbook per process. Rows and columns are 1-based, like A1.
 * Every char* returned here is heap-allocated and must be released with
 * sk_str_free. Functions returning int return 1 on success, 0 on failure;
 * sk_error() then describes the failure.
 */
#ifndef SK33P_ENGINE_H
#define SK33P_ENGINE_H

#ifdef __cplusplus
extern "C" {
#endif

int   sk_init(void);
void  sk_shutdown(void);
void  sk_str_free(char *s);
char *sk_error(void);

/* Workbook */
int   sk_new_book(const char *uri);
int   sk_load(const char *path);          /* .xlsx, .sker/.json, .csv/.tsv */
int   sk_save(const char *path);          /* .xlsx, .sker/.json */
void  sk_recalc(void);

/* Sheets: names joined with '\n' */
char *sk_sheets(void);
int   sk_active_sheet(const char *name);
char *sk_active_sheet_name(void);
int   sk_add_sheet(const char *name);
int   sk_delete_sheet(const char *name);
int   sk_rename_sheet(const char *from, const char *to);
int   sk_last_row(void);
int   sk_last_col(void);

/* Cells on the active sheet */
int   sk_set(int row, int col, const char *text);   /* "=SUM(A1:A3)", "42", "hi", "" clears */
char *sk_display(int row, int col);                  /* formatted value as shown in the grid */
char *sk_input(int row, int col);                    /* what the user typed: formula or raw */
int   sk_kind(int row, int col);                     /* 0 empty, 1 number, 2 text, 3 bool, 4 error */
int   sk_set_format(int row, int col, const char *css);
int   sk_insert_rows(int row, int count);
int   sk_delete_rows(int row, int count);
int   sk_insert_cols(int col, int count);
int   sk_delete_cols(int col, int count);
int   sk_undo(void);
int   sk_redo(void);

/* Helpers */
char *sk_col_name(int col);                          /* 1 -> "A", 28 -> "AB" */
int   sk_parse_ref(const char *ref, int *row, int *col);

#ifdef __cplusplus
}
#endif
#endif
