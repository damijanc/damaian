# How an invoice total is calculated

The backend adds the tax to the net amount and rounds once, at the end. Every
amount is a whole number of cents. The client only formats what it is given.
