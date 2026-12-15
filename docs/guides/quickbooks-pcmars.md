# Coming from QuickBooks or PcMars

Bomcad's Books keeps a checkbook register, bills, invoices, and the reports your accountant asks for, on the double-entry accounts you already keep. This page shows where each job you do in QuickBooks or PcMars is in Bomcad, and how to bring your prior books in.

## Where your work is

| Your work | In QuickBooks or PcMars | In Bomcad |
| --- | --- | --- |
| Write and print checks | Write Checks, Print Checks | **Books → Checkbook & Bank**: **Write check**, then the **Checks** tab to print |
| Deposits and transfers | Make Deposits, Transfer Funds | **Checkbook & Bank**: **Deposit**, **Transfer** |
| Bank downloads | Bank Feeds, Web Connect | **Checkbook & Bank → Bank feed**, from a `.qbo`, `.qfx`, `.ofx`, or `.csv` file |
| Reconcile the bank statement | Reconcile | **Checkbook & Bank → Reconcile** |
| Bills, receipts, and paying vendors | Enter Bills, Pay Bills | **Books → Money Out → Bills & Receipts** |
| 1099s | Vendors set to track 1099s | **Money Out → 1099-NEC / 1099-MISC** |
| Invoices and customer payments | Create Invoices, Receive Payments | **Books → Money In → Invoices & Credit Memos** |
| Grain and livestock sales | Sales receipts; PcMars income accounts | **Money In → Farm Registers**, on a farm |
| Chart of accounts | Chart of Accounts; PcMars accounts and tax lines | **Books → Reports & CPA → Accounts** |
| Profit and loss, balance sheet | Reports | **Reports & CPA → Profit & Loss**, **Balance Sheet**, cash or accrual |
| Schedule F | Tax-line mapping; PcMars tax reports | **Reports & CPA → Schedule F**, on a farm |
| Crop and livestock enterprises | Classes; PcMars enterprise codes | **Reports & CPA → By Enterprise** |
| Equipment, depreciation, and loans | Fixed Asset Item List, Loan Manager | **Books → Equipment, Loans & Tax** |
| Year-end for your accountant | Accountant's Copy | **Reports & CPA → Send to CPA** |

A receipt photo or PDF goes in from **Upload shoebox receipt** on **Books → Overview**, or from **Money Out → Bills & Receipts**.

## Bringing your prior books in

1. Open **Books → Overview**, click **Setup & import**, and choose **Import PcMars or QuickBooks** (on a farm) or **Import QuickBooks**.
2. Choose the **QuickBooks** or **PcMars CSV** tab and select your files.
3. Bomcad reads them and shows the accounts, the transactions, and the total debits and credits. Nothing is saved yet. If debits and credits don't match, it says so and imports nothing.
4. Click **Step 2: Confirm & Import**. Your accounts, contacts, and transactions are now in your books; open the checkbook register or the profit and loss to look them over.

**From QuickBooks Desktop**, export your lists as an `.iif` file (**File → Utilities → Export → Lists to IIF Files**) and save your General Ledger and Trial Balance reports as `.csv` files. **From QuickBooks Online**, export the same reports and lists and save each as a `.csv` file. You can choose several files at once, or one `.zip` holding them. With a Trial Balance among them, Bomcad also checks every account's balance against it.

Depending on the files, Bomcad brings in your chart of accounts with its sub-accounts, customers, vendors with their 1099 settings, items, and your transactions: checks, deposits, invoices, bills, and payments. QuickBooks classes stay on each line, and **Reports & CPA → By Enterprise** can report by class.

**From PcMars**, export your transactions as a `.csv` file. Bomcad reads each row's date, account, payee or description, enterprise, quantity and unit, and amount (or debit and credit):

- Each PcMars account goes to the matching farm account with its Schedule F line, and an account you already have in Bomcad is used rather than copied.
- Each entry keeps its enterprise, such as corn, soybeans, or cattle, so **By Enterprise** shows each one's income and expenses.
- Bushels, head, and gallons stay on each entry, so **By Enterprise** also shows the price per bushel or per head.
- A row with one amount is balanced against your checking account, the way PcMars records it.

## Starting fresh instead

To start without your old files, choose **Opening balances** from **Setup & import** and enter what your bank, credit card, operating line, and loans held on the day you start.

## At tax time

- **Reports & CPA → Schedule F** shows each Schedule F line, cash or accrual, and **By Enterprise** splits the year by crop and herd.
- **Money Out → 1099-NEC / 1099-MISC** lists the vendors and amounts to report.
- **Equipment, Loans & Tax** keeps depreciation (MACRS, Section 179, and sales on Form 4797), equipment loans, and the Form 4136 credit for off-road fuel.
- **Send to CPA** downloads one `.zip` of the year's reports for your accountant.
