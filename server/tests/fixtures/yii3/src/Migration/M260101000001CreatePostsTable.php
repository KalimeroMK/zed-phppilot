<?php

declare(strict_types=1);

namespace App\Migration;

use Yiisoft\Db\Migration\MigrationBuilder;

final class M260101000001CreatePostsTable
{
    public function up(MigrationBuilder $b): void
    {
        $cb = $b->columnBuilder();
        $b->createTable('posts', [
            'id' => $cb::primaryKey(),
            'title' => $cb::string(200)->notNull(),
            'summary' => $cb::text(),
        ]);
    }
}
