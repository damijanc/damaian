<?php

declare(strict_types=1);

namespace Invoices;

final class InvoiceTotal
{
    public function inCents(int $netCents, int $taxPercent): int
    {
        return $netCents + (int) round($netCents * $taxPercent / 100);
    }
}
