<?php

declare(strict_types=1);

use Invoices\InvoiceTotal;
use PHPUnit\Framework\TestCase;

final class InvoiceTotalTest extends TestCase
{
    public function testAddsTheTax(): void
    {
        self::assertSame(119, (new InvoiceTotal())->inCents(100, 19));
    }
}
