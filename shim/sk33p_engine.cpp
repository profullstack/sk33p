// sk33p_engine.cpp: C ABI over SkeeptoEngine (github.com/Stephane-76/SkeeptoEngine).
//
// Mirrors what the engine's own WASM binding (SkReactSpreadSheet/tUISpreadSheet)
// does for each call, so the terminal sees the same results as the browser grid:
// typed text goes through tVariant::Parse + UndoCellValue, edit text comes from
// CellInputString, display text from FormatValueWithCellFormat.
#include <algorithm>
#include <cstdlib>
#include <cstring>
#include <exception>
#include <fstream>
#include <memory>
#include <sstream>
#include <string>
#include <cstdio>
#include <cmath>
#include <iostream>
#include <fcntl.h>
#include <unistd.h>

#include <SkApi.hpp>
#include <SkApplication.hpp>
#include <SkCsvImport.hpp>
#include <SkFormatCssApi.hpp>
#include <SkTools.hpp>
#include <SkExcel2SpreadSheet.hpp>
#include <SkSpreadSheet2Excel.hpp>

#include "sk33p_engine.h"

using namespace SkRoot;
using namespace SkSpreadSheet;

namespace {
std::unique_ptr<SkFormat::tFormatCssApi> g_format;
std::unique_ptr<tApi> g_api;
std::string g_error;
std::string g_uri = "sk33p://book";

char *dup(const std::string &s) {
    char *p = static_cast<char *>(std::malloc(s.size() + 1));
    if (p) std::memcpy(p, s.c_str(), s.size() + 1);
    return p;
}

std::string lower_ext(const std::string &path) {
    auto dot = path.find_last_of('.');
    auto slash = path.find_last_of("/\\");
    if (dot == std::string::npos || (slash != std::string::npos && dot < slash)) return "";
    std::string e = path.substr(dot + 1);
    std::transform(e.begin(), e.end(), e.begin(), [](unsigned char c) { return std::tolower(c); });
    return e;
}

std::string ref_of(int row, int col) { return Base10ToAlpha(col) + std::to_string(row); }

bool ready() {
    if (!g_api) { g_error = "engine not initialised"; return false; }
    return true;
}

// Run a body, turning C++ exceptions into an error string and a 0 return.
template <typename F> int guard(F &&f) {
    if (!ready()) return 0;
    try {
        g_error.clear();
        return f() ? 1 : 0;
    } catch (const std::exception &e) {
        g_error = e.what();
    } catch (...) {
        g_error = "unknown engine exception";
    }
    return 0;
}

void reset_book(const std::string &uri) {
    tApplication::Instance()->ClearUndoRedo();
    if (g_api->ActiveWorkBook() != nullptr) g_api->DeleteWorkBook(g_api->ActiveWorkBook()->Uri());
    g_uri = uri;
}

bool fresh_book(const std::string &uri, bool with_sheet) {
    reset_book(uri);
    if (g_api->NewWorkBook(uri) == nullptr) { g_error = "could not create workbook"; return false; }
    g_api->ActiveWorkBook(uri);
    if (g_api->GetVectorOfSheet().empty() && with_sheet) g_api->AddSheet("Sheet1");
    if (!g_api->GetVectorOfSheet().empty()) g_api->ActiveSheet(g_api->GetVectorOfSheet().front());
    return true;
}

// SkExcel's importer prints diagnostics to stdout, which would land in the
// TUI or the MCP JSON stream. Point fd 1 at /dev/null for the duration.
struct QuietStdout {
    int saved = -1;
    std::streambuf *old = nullptr;
    std::ostringstream sink;
    QuietStdout() {
        std::cout.flush();
        std::fflush(stdout);
        old = std::cout.rdbuf(sink.rdbuf());
        int devnull = ::open("/dev/null", O_WRONLY);
        if (devnull >= 0) {
            saved = ::dup(1);
            ::dup2(devnull, 1);
            ::close(devnull);
        }
    }
    ~QuietStdout() {
        std::cout.rdbuf(old);
        std::fflush(stdout);
        if (saved >= 0) {
            ::dup2(saved, 1);
            ::close(saved);
        }
    }
};

std::string number_text(double d) {
    if (!std::isfinite(d)) return "#NUM!";
    if (d == std::floor(d) && std::fabs(d) < 1e15) {
        char b[32];
        std::snprintf(b, sizeof b, "%.0f", d);
        return std::string(b) == "-0" ? "0" : b;
    }
    char b[40];
    std::snprintf(b, sizeof b, "%.15g", d);
    // trim float noise such as 0.30000000000000004 -> 0.3
    for (int p = 1; p <= 15; ++p) {
        char t[40];
        std::snprintf(t, sizeof t, "%.*g", p, d);
        if (std::strtod(t, nullptr) == d || std::fabs(std::strtod(t, nullptr) - d) <= std::fabs(d) * 1e-15) return t;
    }
    return b;
}

void activate_first_sheet() {
    auto names = g_api->GetVectorOfSheet();
    if (!names.empty()) g_api->ActiveSheet(names.front());
}
} // namespace

extern "C" {

int sk_init(void) {
    try {
        if (g_api) return 1;
        tApplication::Instance()->Locale("us");
        g_format.reset(new SkFormat::tFormatCssApi());
        g_api.reset(new tApi());
        g_api->FormatApi(g_format.get());
        g_api->IsUndoActif(true);
        SkExcel::tExcel2SpreadSheet::RegisterJavascriptCellClasses(*g_api);
        return fresh_book(g_uri, true) ? 1 : 0;
    } catch (const std::exception &e) {
        g_error = e.what();
    } catch (...) {
        g_error = "unknown engine exception";
    }
    return 0;
}

void sk_shutdown(void) {
    // tApi may reference its format API during teardown: destroy it first.
    g_api.reset();
    g_format.reset();
}

void sk_str_free(char *s) { std::free(s); }
char *sk_error(void) { return dup(g_error); }

int sk_new_book(const char *uri) {
    return guard([&] { return fresh_book(uri && *uri ? uri : "sk33p://book", true); });
}

int sk_load(const char *path) {
    return guard([&] {
        std::string p = path ? path : "";
        std::string ext = lower_ext(p);
        if (ext == "xlsx" || ext == "xlsm") {
            if (!fresh_book(p, false)) return false;
            for (auto &n : g_api->GetVectorOfSheet()) g_api->DeleteSheet(n);
            SkExcel::tExcel2SpreadSheet importer;
            importer.SetWriteSkerOnImport(false);
            importer.SetRecalculateAtImport(false);
            bool ok;
            {
                QuietStdout quiet;
                ok = importer.ImportXlsxToApi(p, *g_api);
            }
            if (!ok) {
                g_error = "could not import " + p;
                return false;
            }
            activate_first_sheet();
            return true;
        }
        if (ext == "csv" || ext == "tsv" || ext == "txt") {
            if (!fresh_book(p, true)) return false;
            tCsvImport csv(ext == "tsv" ? '\t' : ',', '"', false);
            if (!csv.Import(p, 1, 1, g_api->ActiveSheet(), g_api->ActiveWorkBook())) {
                g_error = "could not import " + p;
                return false;
            }
            return true;
        }
        // .sker / .json: the engine's own JSON workbook format.
        std::ifstream in(p, std::ios::binary);
        if (!in) { g_error = "cannot open " + p; return false; }
        std::stringstream buf;
        buf << in.rdbuf();
        reset_book(p);
        if (!g_api->ReadJson(buf.str())) {
            g_error = "not a Skeepto workbook: " + p + " " + g_api->ErrorWithDetail();
            return false;
        }
        if (g_api->ActiveWorkBook() == nullptr) { g_error = "workbook missing after load"; return false; }
        g_uri = g_api->ActiveWorkBook()->Uri();
        activate_first_sheet();
        g_api->ActiveWorkBook()->RecalculateAll();
        tApplication::Instance()->ClearUndoRedo();
        return true;
    });
}

int sk_save(const char *path) {
    return guard([&] {
        std::string p = path ? path : "";
        std::string ext = lower_ext(p);
        if (ext == "xlsx") {
            bool ok;
            {
                QuietStdout quiet;
                ok = SkExcel::ExportApiToXlsx(*g_api, p);
            }
            if (!ok) { g_error = "xlsx export failed"; return false; }
            return true;
        }
        if (g_api->ActiveWorkBook() == nullptr) { g_error = "no workbook"; return false; }
        std::string json = g_api->WriteJson(g_api->ActiveWorkBook()->Uri());
        std::ofstream out(p, std::ios::binary | std::ios::trunc);
        if (!out) { g_error = "cannot write " + p; return false; }
        out << json;
        return static_cast<bool>(out);
    });
}

void sk_recalc(void) {
    guard([] {
        if (g_api->ActiveWorkBook()) g_api->ActiveWorkBook()->RecalculateAll();
        return true;
    });
}

char *sk_sheets(void) {
    std::string out;
    guard([&] {
        for (auto &n : g_api->GetVectorOfSheet()) {
            if (!out.empty()) out += '\n';
            out += n;
        }
        return true;
    });
    return dup(out);
}

int sk_active_sheet(const char *name) {
    return guard([&] { return g_api->ActiveSheet(name ? name : "") != nullptr; });
}

char *sk_active_sheet_name(void) {
    std::string out;
    guard([&] {
        if (g_api->ActiveSheet()) out = g_api->ActiveSheet()->Name();
        return true;
    });
    return dup(out);
}

int sk_add_sheet(const char *name) {
    return guard([&] { return g_api->UndoAddSheet(name ? name : ""); });
}
int sk_delete_sheet(const char *name) {
    return guard([&] {
        if (g_api->GetVectorOfSheet().size() <= 1) { g_error = "a workbook needs one sheet"; return false; }
        bool ok = g_api->UndoDeleteSheet(name ? name : "");
        activate_first_sheet();
        return ok;
    });
}
int sk_rename_sheet(const char *from, const char *to) {
    return guard([&] { return g_api->UndoRenameSheet(from ? from : "", to ? to : ""); });
}

int sk_last_row(void) {
    int n = 0;
    guard([&] { if (g_api->ActiveSheet()) n = (int)g_api->ActiveSheet()->LastRow(); return true; });
    return n < 0 ? 0 : n;
}
int sk_last_col(void) {
    int n = 0;
    guard([&] { if (g_api->ActiveSheet()) n = (int)g_api->ActiveSheet()->LastCol(); return true; });
    return n < 0 ? 0 : n;
}

int sk_set(int row, int col, const char *text) {
    return guard([&] {
        std::string ref = ref_of(row, col);
        std::string t = text ? text : "";
        if (t.empty()) return g_api->UndoRaz(ref, true);
        tVariant v;
        v.Parse(t);
        bool ok = g_api->UndoCellValue(ref, v);
        if (!ok && g_error.empty()) g_error = g_api->ErrorWithDetail();
        return ok;
    });
}

int sk_kind(int row, int col) {
    int k = 0;
    guard([&] {
        if (g_api->ActiveSheet() == nullptr) return true;
        tVariant v = g_api->CellValue(row, col);
        if (v.IsError()) k = 4;
        else if (v.IsBool()) k = 3;
        else if (v.IsNumeric() || v.IsDate()) k = 1;
        else if (v.IsNull() || v.IsExcelNull()) k = 0;
        else k = v.Str().empty() ? 0 : 2;
        return true;
    });
    return k;
}

char *sk_display(int row, int col) {
    std::string out;
    guard([&] {
        if (g_api->ActiveSheet() == nullptr) return true;
        std::string ref = ref_of(row, col);
        tVariant v = g_api->CellCalculableScalarValue(ref);
        // Same order as sk_kind: a formula result can report IsNull and IsNumeric at once.
        if (v.IsError()) { out = v.Str(); if (out.empty()) out = v.String(); return true; }
        if (v.IsBool()) {
            out = v.Str();
            std::transform(out.begin(), out.end(), out.begin(), ::toupper);
            if (out == "1") out = "TRUE";
            if (out == "0") out = "FALSE";
            return true;
        }
        if (v.IsInt() || v.IsDouble()) {
            // Double() throws on an int variant: read whichever the cell holds.
            double d = v.IsInt() ? (double)v.Int() : v.Double();
            if (!g_api->CellFormat(ref).empty()) out = g_api->FormatValueWithCellFormat(ref, d);
            if (out.find_first_not_of(' ') == std::string::npos) out = number_text(d);
            return true;
        }
        if (v.IsDate() || v.IsNumeric()) {
            out = v.Str();
            return true;
        }
        if (v.IsNull() || v.IsExcelNull()) return true;
        out = v.Str();
        if (out.empty()) out = v.String();
        return true;
    });
    return dup(out);
}

char *sk_input(int row, int col) {
    std::string out;
    guard([&] {
        if (g_api->ActiveSheet() == nullptr) return true;
        std::string ref = ref_of(row, col);
        if (g_api->Cell(ref) == nullptr) return true;
        std::string f = g_api->Formula(ref, nullptr, true);
        if (!f.empty()) {
            out = f[0] == '=' ? f : "=" + f;
            return true;
        }
        out = g_api->CellInputString(ref);
        if (out.rfind("Error ", 0) == 0) out.clear();
        return true;
    });
    return dup(out);
}

int sk_set_format(int row, int col, const char *css) {
    return guard([&] { return g_api->UndoCellFormat(ref_of(row, col), css ? css : ""); });
}

int sk_insert_rows(int row, int count) { return guard([&] { return g_api->UndoInsertRow(row, count); }); }
int sk_delete_rows(int row, int count) { return guard([&] { return g_api->UndoDeleteRow(row, count); }); }
int sk_insert_cols(int col, int count) { return guard([&] { return g_api->UndoInsertCol(col, count); }); }
int sk_delete_cols(int col, int count) { return guard([&] { return g_api->UndoDeleteCol(col, count); }); }
int sk_undo(void) { return guard([] { return g_api->Undo(); }); }
int sk_redo(void) { return guard([] { return g_api->Redo(); }); }

char *sk_col_name(int col) { return dup(Base10ToAlpha(col)); }

int sk_parse_ref(const char *ref, int *row, int *col) {
    tIndex r = 0, c = 0;
    if (!ref || !ParseCell(ref, r, c)) return 0;
    if (row) *row = (int)r;
    if (col) *col = (int)c;
    return 1;
}

} // extern "C"
