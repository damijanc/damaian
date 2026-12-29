<?php

declare(strict_types=1);

namespace Orders;

final class OrderNumber
{
    public function format(int $number): string
    {
        return 'A' . $number;
    }
}
