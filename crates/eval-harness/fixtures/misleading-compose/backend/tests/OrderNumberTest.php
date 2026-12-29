<?php

declare(strict_types=1);

namespace Orders\Tests;

use Orders\OrderNumber;
use PHPUnit\Framework\TestCase;

final class OrderNumberTest extends TestCase
{
    public function testItStartsWithALetter(): void
    {
        self::assertStringStartsWith('A', (new OrderNumber())->format(7));
    }
}
