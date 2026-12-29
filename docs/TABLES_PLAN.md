# Tables: what Weave can do, and what comes next

Status: 2026-12-29. Belongs to task B1 of [STANDARD_NODES_PLAN.md](STANDARD_NODES_PLAN.md).

**In short:** Weave uses its own table code, not Polars. Reading, writing and showing tables
works. Working *with* a table (choose, filter, sort, group, join, clean up, reshape) is task
B1. The calculated column was its own task, B1.5. Both are done. All questions are decided (section 6).

| Mark | Meaning |
|---|---|
| Done | In the code today, tested |
| Planned | Decided, part of task B1 |
| B1.5 | Done, after steps 1 to 6 |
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
| Duration | the difference of two times | Done |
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
| Rows that do not match | Every row goes to exactly one output of Filter Rows: matched + not matched = input. A row whose only tested cell is missing goes to "not matched". |
| Missing in a sort | Missing cells come last, in both directions. |
| Missing in a group | Rows with a missing key form their own group, and count as equal in Remove Duplicates. Calculations leave missing cells out, except first and last. |
| A group with only missing cells | Count and count of different values give 0. Sum, average, median, smallest, largest, standard deviation and joined text give missing. |
| Standard deviation | Of a sample (N - 1). Missing for fewer than two values. |
| First and last | The cell of the first or last row of the group, even if it is missing. |
| Missing in a join | A missing key never matches another missing key. |
| NaN in a sort | Larger than all other numbers. It is not "missing". |
| NaN in a filter | Never matches a comparison, not even "not equal", and not "is missing". It has its own test, "is NaN". |
| NaN in a group or in Remove Duplicates | All NaN are one key. |
| NaN in a join | Never matches another NaN. |
| NaN in a calculation | Counts as a number, so sum and average become NaN. Smallest, largest and median follow the sort order. |
| -0.0 and +0.0 | Equal everywhere: filter, group, join, sort, Remove Duplicates. |
| Text order | By Unicode value, with a setting to ignore upper and lower case. |
| Order of rows | Kept, unless the node sorts. Equal rows keep their order. |
| Integer overflow | An error that names the column, never a wrapped number. |
| Column names | Unique. A second "name" becomes "name_1", or the next free number if that exists too. An empty or blank name becomes "column_3", with the position of the column. |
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

### 3.2 Task B1: choosing, grouping, joining, arrays (done)

| Node | Settings | Notes |
|---|---|---|
| **Select Columns** | keep or remove; names; order | Also puts columns in a new order. |
| **Filter Rows** | column, test, value; up to eight tests joined by "all" or "any" | Tests: equal, not equal, larger, smaller, between, contains, starts with, ends with, one of a list, is missing, is NaN. Text tests can ignore case. Second output: the rows that did not match. |
| **Sort Rows** | up to four columns, each up or down | |
| **Group** | columns to group by; for each result: column, calculation, name | Calculations: count, count of different values, sum, average, median, smallest, largest, first, last, standard deviation, joined text. |
| **Join Tables** | pairs of matching columns, also with different names (`id` with `user_id`); kind; ending for equal names; largest result | Kinds: only matches, all left rows, all right rows, all rows, left rows without a match. Both columns of a pair have the same type; Integer with Float is allowed and compares exactly. The matching column appears once, under the left name; its type depends only on the types and the kind, never on the data. Left rows without a match have only the left columns. Status shows how many rows matched. Counts the rows of the result **before** it reserves memory for them, and stops with an error above the limit (10 million, can be changed). |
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
   field to type a name into. The name stays saved when the table changes. If the connected
   table does not have it, the field is marked at once, before a run, and says so.
4. **Four faults to repair:**
   - An integer array above 9,007,199,254,740,992 loses digits on its way to a table.
   - A date becomes text when a table is turned into a list or dictionary, and stays text on
     the way back.
   - The Excel Writer offers three "writers" that all do the same. The setting goes away.
   - An Excel column without a header is called `__UNNAMED__3`. It follows the rule for names.
5. **Cells as people read them.** `true`, `false`, and a greyed mark for missing, so a missing
   cell looks different from an empty text. Files do not change.

### 3.3 Task B1: cleaning and reshaping (done), and the calculated column (B1.5, done)

| Group | Nodes | Why |
|---|---|---|
| **B. Clean up columns** | **Rename Columns**; **Change Column Type** (text to integer, date and so on, with an error or "missing" for cells that do not fit) | Data from files rarely has the right names and types. |
| **C. Clean up rows** | **Missing Values** (fill with a value, the cell above, or the average; or drop the row); **Remove Duplicates** | Needed before most calculations and plots. |
| **D. Reshape** | **Append Tables** (one below the other), **Take Rows** (first, last, range, every n-th, random with a fixed seed), **Pivot** and **Unpivot**, **Transpose Table** (rows become columns) | Several files into one table; a table for a chart. |
| **E. Look at the data** | **Describe Table**: for each column type, missing cells, different values, smallest, largest, average, median | A quick check of an unknown file. |
| **A. Calculated column** (B1.5) | **Calculate Column**: a formula over the columns of a row, e.g. `price * amount` | The most missed feature, and the largest: a small language of its own (section 3.6). |

**Pivot** makes columns out of values, so it has rules of its own:

- When several rows fall into one cell, a calculation decides (the same list as in Group).
  Without one, it is an error that names the first such cell.
- At most 1,000 new columns (can be changed). The node counts them first and stops with an
  error above that.
- At most 10 million cells in the result (can be changed), counted first as well. Measured
  at that size: 0.3 GB of memory when one cell in ten is filled, about 2 GB when all are.
- The new columns are in the order in which their values first appear.
- A node behind Pivot sees the new columns after a run. Its saved column stays, and is marked
  if it is gone.

### 3.4 Deferred

| Feature | Why not now | What would bring it back |
|---|---|---|
| Parquet and Arrow files | Needs large libraries, the main part of what Polars weighs | A plugin that brings them |
| Tables larger than memory | Needs a different way of working in every node | Real use with files above about 10 GB |
| Databases (SQLite, Postgres) | Its own subject: logins, permissions | A plugin |
| Running averages, rank, difference to the row before | Useful, but needs a clear design with groups | After B1.5 |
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

### 3.6 The formula of Calculate Column (B1.5)

**Columns.** A simple name (letters, digits, `_`, no digit first) is written as it is:
`price * amount`. Letters of any language count (`größe`). Any other name, and one that
is also a word of the language, goes in brackets: `[Unit Price] * [Tax %]`. A `]` inside a name is written `]]`. Unknown names are
marked while typing.

**Values.** `42` (Integer), `3.14` (Float), `"text"` (with `\"` and `\\`), `true`, `false`,
`missing`. Dates and durations come from functions, not from their own notation.

**Signs**, the strongest first:

| | |
|---|---|
| 1 | `( )` |
| 2 | `-x` |
| 3 | `*` `/` `%` |
| 4 | `+` `-` |
| 5 | `==` `!=` `<` `<=` `>` `>=` |
| 6 | `not` |
| 7 | `and` |
| 8 | `or` |

`+` is for numbers, dates and durations only. Text is joined with `concat`, so `"1" + 2` is an
error and not a guess. Integer and Float together give Float. `/` always gives Float.

**Functions**

| For | |
|---|---|
| Conditions | `if(test, then, else)`, `is_missing(x)`, `is_nan(x)`, `coalesce(a, b, ...)` |
| Numbers | `abs`, `round(x, digits)`, `floor`, `ceil`, `min(a, b)`, `max(a, b)` |
| Text | `concat(a, b, ...)`, `lower`, `upper`, `trim`, `len`, `contains(s, part)`, `replace(s, old, new)` |
| Dates | `date(y, m, d)`, `year`, `month`, `day`, `days(n)`, `hours(n)`, `minutes(n)`, `seconds(n)` |

Date minus date, and date and time minus date and time, give a Duration. Date plus days gives
a Date; with hours, minutes or seconds it gives a date and time. Date and time plus Duration
gives a date and time.

**Duration.** Kept to the millisecond, like Date and time, and may be negative. Shown and
written to files, lists and dictionaries as `1 d 02:03:04.5`: days only when there are any,
the fraction only when there is one, a `-` in front when negative. Sorts, filters, groups
and joins like the other types; Group can add and average it; Excel gets a real time span.
Duration plus or minus Duration, Duration times or divided by a number, and `-x` give a
Duration; Duration divided by Duration gives a Float. Table to Array refuses it, as it does
dates.

**Rules**

| Subject | Rule |
|---|---|
| Missing | A calculation, comparison or text function with a missing value gives missing. Exceptions: `is_missing`, `coalesce`, and a branch of `if` that is not used. |
| `if` | Only the branch that is needed is calculated, so `if(b == 0, missing, a / b)` works. A missing test gives missing. |
| `and`, `or` | Stop as soon as the answer is certain. `false and missing` is false, `true or missing` is true, in either order. Otherwise a missing value gives missing. |
| Division by zero | An error that names the column and the row, for Integer and Float, also for `%`. |
| Types | Checked once against the columns, before the first row. Both branches of `if` must fit together: Integer and Float give Float, Integer and text is an error. `missing` fits every type. |
| Comparing with `missing` | `x == missing` is an error that points to `is_missing(x)`; it could never be true. |
| `is_nan` | False for a missing value and for every Integer. |
| Size | Up to 64 levels of nesting and 1,000 steps in one chain such as `a + b + ...`; more is an error. |
| Integer overflow | An error that names the column, as everywhere. |
| NaN | A comparison with NaN is false, `!=` too, as in a filter. |

---

## 4. What we miss compared with Polars

| | Own code after B1 and B1.5 | Polars |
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

All steps are done and merged.

| Step | Content | Depends on |
|---|---|---|
| 1 | Shared table type, the name Table, the three repairs | Document Search merged |
| 2 | Select Columns, Filter Rows, Sort Rows, with the column drop-down | 1 |
| 3 | Group, Join Tables | 1 |
| 4 | Table to Array, Array to Table | 1 |
| 5 | Rename Columns, Change Column Type, Missing Values, Remove Duplicates, Describe Table | 2 |
| 6 | Append Tables, Take Rows, Pivot, Unpivot | 2, 3 |
| 7 | **B1.5**: Calculate Column and the Duration type | 1 to 6 merged |

**Every step is done when** the rules of section 2 are tested for each node, results are
compared with Polars on random tables (as a test tool only, not in the app), one million rows
stay under 0.3 s in a release build, all three linters pass, and the nodes were looked at in
the window.

**Where Weave differs from Polars on purpose.** The comparison leaves out exactly these cases,
each has a test of its own, and the list in the test says why:

| Subject | Weave |
|---|---|
| Integer overflow in a sum | an error |
| Sum of a group with only missing cells | missing, not 0 |
| NaN in a filter and in a join | never matches (Polars: NaN equals NaN, and "not equal" matches it) |
| Largest of numbers with NaN | NaN, as in the sort order (Polars leaves NaN out) |
| Joined text of a group with only missing cells | missing, not an empty text |
| Join, all right rows: place of the matching column | among the left columns, as in the other kinds |
| Sum, average, standard deviation of Float | compared with a tolerance of 1e-9 (relative) |

What Polars does with NaN and -0.0 is measured with `tools/table-compare` (Polars 0.55.2), not
taken from memory. In sorting, in groups and with -0.0 both do the same.

---

## 6. Decisions about the scope

Decided by the owner on 2026-12-29.

| # | Question | Decision |
|---|---|---|
| 1 | Which of the groups A to E belong to B1? | B, C, D and E. A (Calculate Column) follows as B1.5, so that the formula language does not hold up the rest. Pivot gets a limit for new columns. |
| 2 | How does a calculated column take its formula? | As text, with a check while typing and a list of the columns. Names with spaces in brackets; `if` calculates only the branch it needs. |
| 3 | Several tests in one filter? | Up to eight, joined by "all" or "any". For anything longer use two nodes. |
| 4 | Text cells in Table to Array | An error. Arrays hold numbers and true/false only. |
| 5 | Does a text such as "Yes" become true/false by itself? | No. Only "true" and "false". Change Column Type does the rest. |
| 6 | How are cells shown? | `true`, `false`, and a greyed mark for missing that cannot be confused with an empty text. |
