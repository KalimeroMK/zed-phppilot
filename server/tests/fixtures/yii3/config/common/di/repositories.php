<?php

declare(strict_types=1);

use App\Repository\ActiveRecordPostRepository;
use App\Repository\PostRepositoryInterface;

return [
    PostRepositoryInterface::class => ActiveRecordPostRepository::class,
];
