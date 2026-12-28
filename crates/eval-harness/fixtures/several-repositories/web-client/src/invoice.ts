export interface Invoice {
  id: string;
  total_cents: number;
}

export function formatTotal(invoice: Invoice): string {
  return (invoice.total_cents / 100).toFixed(2);
}
