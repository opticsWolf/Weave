# Tables: what Weave can do, and what comes next

Status: 2026-12-29. Belongs to task B1 of [STANDARD_NODES_PLAN.md](STANDARD_NODES_PLAN.md).

**In short:** Weave uses its own table code, not Polars. Reading, writing and showing tables
works. Working *with* a table (choose, filter, sort, group, join) is planned next. Five more
groups of features are proposed, and six questions are open (section 6).

| Mark | Meaning |
|---|---|
| Done | In the code today, tested |
| Planned | Decided, part of task B1 |
| Proposed | Recommended, waits for a decision (section 6) |
| Deferred | Useful, but not now; the reason is given |
| Left out | Not planned, on purpose |

---

## 1. Decisions made

| Question | Decision |
|---|---|
| Library | Weave's own code (`crates/weave-nodes-table`). |
| Name | The type is called **Table** everywhere the user sees it, not DataFrame. |
| Class in the menu | **Table**, with the groups Read, Write, Show and new ones for B1. |
| Failures | A node that cannot do its work returns an error. It never returns a made-up value. |
| Excel | Stays on calamine (read) and rust_xlsxwriter (write). |

**Why not Polars.** Measured with one million rows, best of five runs, our code on one thread:

| | Own code | Polars 0.55 |
|---|---|---|
| Filter | 11 ms | 3 ms |
| Sort | 72 ms | 21 ms |
| Group | 11 ms | 13 ms |
| Join | 70 ms | 14 ms |
| Size added to the app (78 MB today) | 0.2 MB | about 60 MB |
| Libraries added | 0 | about 75 |
| Clean release build | 10 s | over 7 min |

Our code is fast enough for tables that fit in memory. We give up very large data, a query
planner, and about 300 ready-made functions. Section 4 lists what that means in practice.

---

## 2. What a table is

A table has named columns of equal length. Each column has one type:

| Column type | Holds | Status |
|---|---|---|
| Integer | whole numbers, 64 bit | Done |
| Float | numbers with a fraction, 64 bit | Done |
| True/False | | Done |
| Text | | Done |
| Date | a day | Done |
| Date and time | to the millisecond, no time zone | Done |
| Duration | the difference of two times | Proposed, with the calculated column |
| Category | a few texts that repeat often, stored once | Deferred: saves memory, no new ability |
| Decimal (exact, for money) | | Deferred: needs its own arithmetic in every node |
| Time of day | | Deferred: rare |
| List or dictionary in a cell | | Left out: use lists and dictionaries for that |

Every cell can be **missing**. Missing is not the same as an empty text, 0 or NaN.

### Rules every table node follows

These rules hold for all nodes, so a result never surprises.

| Subject | Rule |
|---|---|
| Missing in a filter | A missing cell never matches, except in the test "is missing". |
| Missing in a sort | Missing cells come last, in both directions. |
| Missing in a group | Rows with a missing key form their own group. Sum, average, smallest and largest leave missing cells out. |
| Missing in a join | A missing key never matches another missing key. |
| NaN | Counts as a number that is larger than all others in a sort. It is not "missing". |
| Text order | By Unicode value, with a setting to ignore upper and lower case. |
| Order of rows | Kept, unless the node sorts. Equal rows keep their order. |
| Integer overflow | An error that names the column, never a wrapped number. |
| Column names | Unique. A second "name" becomes "name_1". |
| A column that does not exist | An error that lists the columns there are. |
| Large tables | Work stops at once when the run is cancelled. |

---

## 3. Features and nodes

### 3.1 Done

| Node | What it does |
|---|---|
| **CSV Reader** | Finds encoding, separator, header row, decimal sign, dates and column types from the whole file. Each can be set by hand. Reads in small steps, so memory stays low. Reports what it found. |
| **CSV Writer** | Separator, encoding, decimal sign, header, quoting, line ending. Writes beside the target, then moves the file into place. Only on Save. |
| **Excel Reader** | xlsx, xlsm, xls, xlsb, ods. One sheet, with or without a header row. Lists the sheets. |
| **Excel Writer** | xlsx, one sheet, columns fitted to their content. Only on Save. |
| **Table View** | Shows a table or an array of any size and reads only the visible cells. |
| **Conversions on a wire** | Table to and from List, Dictionary, JSON and Array. |
| **Write JSON** | Also writes a table, as a list of rows. |

### 3.2 Planned (task B1)

| Node | Settings | Notes |
|---|---|---|
| **Select Columns** | keep or remove; names; order | Also puts columns in a new order. |
| **Filter Rows** | column, test, value; several tests joined by "all" or "any" | Tests: equal, not equal, larger, smaller, between, contains, starts with, ends with, one of a list, is missing. Text tests can ignore case. Second output: the rows that did not match. |
| **Sort Rows** | up to four columns, each up or down | |
| **Group** | columns to group by; for each result: column, calculation, name | Calculations: count, count of different values, sum, average, median, smallest, largest, first, last, standard deviation, joined text. |
| **Join Tables** | matching columns; kind; ending for equal names | Kinds: only matches, all left rows, all right rows, all rows, left rows without a match. Checks that both columns have the same type. Status shows how many rows matched. Warns before a result over 10 million rows. |
| **Table to Array** | which columns; what a missing cell becomes | One column gives a 1-D array. Text columns are an error. |
| **Array to Table** | column names | One name per column. |
| **Length, Is Empty, Get Item** (exist) | | Learn to take a table: number of rows, no rows, one column by name. |

Shared work in B1, before the nodes:

1. **One table type for all crates.** Table nodes only recognise the type in
   `weave-nodes-table`. Document Search has its own one, and a plugin cannot make one at all.
   The type moves to a crate that every node crate can use.
2. **The name.** `DataFrame` becomes `Table` in the type registry, messages, declarations and
   the Python and TypeScript kits. Saved graphs with the old name may break; that is accepted.
3. **Choosing a column.** A drop-down with the columns of the connected table, not a text
   field to type a name into. The name stays saved when the table changes.
4. **Three faults to repair:**
   - An integer array above 9,007,199,254,740,992 loses digits on its way to a table.
   - A date becomes text when a table is turned into a list or dictionary, and stays text on
     the way back.
   - The Excel Writer offers three "writers" that all do the same. The setting goes away.

### 3.3 Proposed

| Group | Nodes | Why |
|---|---|---|
| **A. Calculated column** | **Calculate Column**: a formula over the columns of a row, e.g. `price * amount`. Numbers, comparison, text, dates, if/else. | The most missed feature. Without it every calculation needs a detour through arrays. |
| **B. Clean up columns** | **Rename Columns**; **Change Column Type** (text to integer, date and so on, with an error or "missing" for cells that do not fit) | Data from files rarely has the right names and types. |
| **C. Clean up rows** | **Missing Values** (fill with a value, the cell above, or the average; or drop the row); **Remove Duplicates** | Needed before most calculations and plots. |
| **D. Reshape** | **Append Tables** (one below the other), **Take Rows** (first, last, range, every n-th, random with a fixed seed), **Pivot** and **Unpivot** | Several files into one table; a table for a chart. |
| **E. Look at the data** | **Describe Table**: for each column type, missing cells, different values, smallest, largest, average, median | A quick check of an unknown file. |

### 3.4 Deferred

| Feature | Why not now | What would bring it back |
|---|---|---|
| Parquet and Arrow files | Needs large libraries, the main part of what Polars weighs | A plugin that brings them |
| Tables larger than memory | Needs a different way of working in every node | Real use with files above about 10 GB |
| Databases (SQLite, Postgres) | Its own subject: logins, permissions | A plugin |
| Running averages, rank, difference to the row before | Useful, but needs a clear design with groups | After group A |
| Join on the nearest value (times) | Special case | Request from real use |
| Split by a column into many tables | Weave has no loop over tables yet | Branches and loops |
| Work on several processor cores | One million rows take under 0.1 s today | When tables above 10 million rows become normal |
| Tables as plugin inputs and outputs | The border between app and plugin passes lists, not tables | After the shared type (3.2, step 1) |
| Editing cells in Table View | Changes data by hand, which a graph cannot repeat | Its own node, "Table Input" |
| Several sheets in one Excel file, cell formats | | Request from real use |
| Time zones | Easy to get wrong without anyone noticing | Together with date and time nodes |

### 3.5 Left out

Index columns as in pandas, several header levels, lists inside cells, SQL as text, and a
full copy of the Polars or pandas functions. A Python node covers special cases.

---

## 4. What we miss compared with Polars

| | Own code after B1 and groups A to E | Polars |
|---|---|---|
| Everyday work on tables | yes | yes |
| 1 million rows | yes, 10 to 70 ms per step | yes, 3 to 20 ms |
| 10 million rows | usable, about 1 s per step | yes |
| Larger than memory | no | yes |
| Parquet, Arrow | no | yes |
| Rolling windows, nearest-time joins | later | yes |
| Several cores | later | yes |
| Combined steps made faster by a planner | no | yes |
| Exact decimals, time zones | no | yes |

The nodes and their settings do not depend on the library. If tables ever outgrow our code,
the inside can change without changing a single graph.

---

## 5. Order of work

| Step | Content | Depends on |
|---|---|---|
| 1 | Shared table type, the name Table, the three repairs | Document Search merged |
| 2 | Select Columns, Filter Rows, Sort Rows, with the column drop-down | 1 |
| 3 | Group, Join Tables | 1 |
| 4 | Table to Array, Array to Table | 1 |
| 5 | Groups B, C and E (simple nodes) | 2, decision 1 |
| 6 | Group D | 2, decision 1 |
| 7 | Group A, calculated column | 2, decisions 1 and 2 |

**Every step is done when** the rules of section 2 are tested for each node, results are
compared with Polars on random tables (as a test tool only, not in the app), one million rows
stay under 0.3 s in a release build, all three linters pass, and the nodes were looked at in
the window.

---

## 6. Open decisions

| # | Question | Recommendation |
|---|---|---|
| 1 | Do the proposed groups A to E become part of B1? | Yes, all five. B, C, D and E are small. A is the largest. |
| 2 | How does a calculated column take its formula: as text (`price * amount`) or by choosing column, sign and column? | As text, with a check while typing and a list of the columns. It covers both simple and longer formulas. |
| 3 | Should one filter hold several tests, or is it one test per node? | Several, up to eight, joined by "all" or "any". For anything longer use two nodes. |
| 4 | What do text cells become in Table to Array? | An error. Arrays hold numbers and true/false only. |
| 5 | Does a CSV or Excel text such as "Yes" become true/false by itself? | No. Only "true" and "false", as today. Change Column Type does the rest. |
| 6 | Keep the Python-style cell text (`True`, `null`) or show plain words? | Plain: `true`, `false`, and an empty, greyed cell for missing. Files do not change. |
